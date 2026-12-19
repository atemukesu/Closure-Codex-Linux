//! Animation frames are uploaded to the inactive pixmap. Only complete frames
//! become the X11 window background, including all transparent pixels.
use x11rb::{
    connection::Connection,
    protocol::{shape, xproto::*},
    rust_connection::RustConnection,
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

pub struct Preview {
    // Closing this private connection releases the window, pixmap and colormap.
    conn: std::sync::Arc<RustConnection>,
    parent: Window,
    root: Window,
    position: (i32, i32),
    window: Window,
    origin: (i32, i32),
    size: (u16, u16),
    front: Pixmap,
    back: Pixmap,
    gc: Gcontext,
    composited: bool,
    interactive: bool,
    opaque_pixels: Vec<u8>,
}

impl Preview {
    pub fn create(
        parent: Window,
        data: &[u8],
        webview: Option<tauri::WebviewWindow>,
    ) -> Result<Self> {
        let header = data.get(..16).ok_or("missing drag header")?;
        let mut fields = header
            .chunks_exact(4)
            .map(|b| i32::from_le_bytes(b.try_into().unwrap()));
        let (x, y) = (fields.next().unwrap(), fields.next().unwrap());
        let w = u16::try_from(fields.next().unwrap())?;
        let h = u16::try_from(fields.next().unwrap())?;
        if w == 0
            || h == 0
            || w > 4096
            || h > 4096
            || data.len() != 16 + 4 * w as usize * h as usize
        {
            return Err("invalid drag bitmap".into());
        }
        let (conn, index) = x11rb::connect(None)?;
        let screen = &conn.setup().roots[index];
        let root = screen.root;
        let pos = conn.translate_coordinates(parent, root, 0, 0)?.reply()?;
        let origin = (i32::from(pos.dst_x), i32::from(pos.dst_y));
        let visual = screen
            .allowed_depths
            .iter()
            .find(|d| d.depth == 32)
            .and_then(|d| {
                d.visuals
                    .iter()
                    .find(|v| v.class == VisualClass::TRUE_COLOR && v.red_mask == 0xff0000)
            })
            .ok_or("no ARGB visual")?
            .visual_id;
        let cmap = conn.generate_id()?;
        let window = conn.generate_id()?;
        let pixmap = conn.generate_id()?;
        let gc = conn.generate_id()?;
        conn.create_colormap(ColormapAlloc::NONE, cmap, root, visual)?;
        conn.create_pixmap(32, pixmap, root, w, h)?;
        conn.create_gc(gc, pixmap, &CreateGCAux::new())?;
        let back = conn.generate_id()?;
        conn.create_pixmap(32, back, root, w, h)?;
        let attrs = CreateWindowAux::new()
            .background_pixmap(pixmap)
            .border_pixel(0)
            .override_redirect(1)
            .event_mask(
                EventMask::BUTTON_PRESS
                    | EventMask::BUTTON_RELEASE
                    | EventMask::BUTTON1_MOTION
                    | EventMask::STRUCTURE_NOTIFY,
            )
            .colormap(cmap);
        conn.create_window(
            32,
            window,
            root,
            (origin.0 + x) as i16,
            (origin.1 + y) as i16,
            w,
            h,
            0,
            WindowClass::INPUT_OUTPUT,
            visual,
            &attrs,
        )?
        .check()?;
        // Without an X compositor, alpha alone would leave a black rectangle.
        let selection = conn
            .intern_atom(false, format!("_NET_WM_CM_S{index}").as_bytes())?
            .reply()?
            .atom;
        let composited = conn.get_selection_owner(selection)?.reply()?.owner != 0;
        let conn = std::sync::Arc::new(conn);
        let mut preview = Self {
            conn: conn.clone(),
            parent,
            root,
            position: (x, y),
            window,
            origin,
            size: (w, h),
            front: pixmap,
            back,
            gc,
            composited,
            interactive: webview.is_some(),
            opaque_pixels: Vec::new(),
        };
        preview.paint(&data[16..])?;
        if !preview.interactive {
            use shape::ConnectionExt as _;
            conn.shape_rectangles(
                shape::SO::SET,
                shape::SK::INPUT,
                ClipOrdering::UNSORTED,
                window,
                0,
                0,
                &[],
            )?
            .check()?;
        }
        preview.conn.map_window(window)?.check()?;
        let Some(webview) = webview else {
            return Ok(preview);
        };
        // X11 keeps the implicit grab until release, including fast drags
        // beyond the currently painted silhouette.
        std::thread::spawn(move || {
            use x11rb::protocol::Event;
            while let Ok(event) = conn.wait_for_event() {
                let (kind, button, x, y) = match event {
                    Event::ButtonPress(e) if e.detail <= 3 => (0, e.detail, e.root_x, e.root_y),
                    Event::ButtonRelease(e) if e.detail <= 3 => (1, e.detail, e.root_x, e.root_y),
                    Event::MotionNotify(e) => (2, 1, e.root_x, e.root_y),
                    Event::DestroyNotify(_) => break,
                    _ => continue,
                };
                let Ok(cookie) = conn.translate_coordinates(root, parent, x, y) else {
                    break;
                };
                let Ok(p) = cookie.reply() else { break };
                if webview
                    .eval(format!(
                        "window.closureCompanion?.petPointer?.({kind},{button},{},{})",
                        p.dst_x, p.dst_y
                    ))
                    .is_err()
                {
                    break;
                }
            }
        });
        Ok(preview)
    }

    pub fn matches_size(&self, header: &[u8]) -> bool {
        header[8..12] == i32::from(self.size.0).to_le_bytes()
            && header[12..16] == i32::from(self.size.1).to_le_bytes()
    }

    pub fn paint(&mut self, pixels: &[u8]) -> Result<()> {
        use shape::ConnectionExt as _;
        let (w, h) = self.size;
        if pixels.len() != 4 * w as usize * h as usize {
            return Err("incorrect preview frame length".into());
        }
        let conn = &self.conn;
        let window = self.window;
        let pixmap = self.back;
        let gc = self.gc;
        let stride = 4 * w as usize;
        let rows = 240_000 / stride;
        // An uncomposited X server ignores alpha. Undo premultiplication
        // inside the shape so partially covered edges don't turn black.
        let upload = if self.composited {
            pixels
        } else {
            self.opaque_pixels.clear();
            self.opaque_pixels.extend_from_slice(pixels);
            for pixel in self.opaque_pixels.chunks_exact_mut(4) {
                let alpha = u16::from(pixel[3]);
                if (32..255).contains(&alpha) {
                    for channel in &mut pixel[..3] {
                        *channel = ((u16::from(*channel) * 255 + alpha / 2) / alpha).min(255) as u8;
                    }
                }
            }
            &self.opaque_pixels
        };
        for (index, part) in upload.chunks(rows * stride).enumerate() {
            conn.put_image(
                ImageFormat::Z_PIXMAP,
                pixmap,
                gc,
                w,
                (part.len() / stride) as u16,
                0,
                (index * rows) as i16,
                0,
                32,
                part,
            )?;
        }

        conn.change_window_attributes(
            window,
            &ChangeWindowAttributesAux::new().background_pixmap(pixmap),
        )?;
        if self.interactive || !self.composited {
            let mut mask = Vec::new();
            for (y, row) in pixels.chunks_exact(stride).enumerate() {
                let mut start = None;
                for (x, opaque) in row
                    .chunks_exact(4)
                    .map(|p| p[3] >= 32)
                    .chain([false])
                    .enumerate()
                {
                    if opaque {
                        start.get_or_insert(x);
                    } else if let Some(left) = start.take() {
                        mask.push(Rectangle {
                            x: left as i16,
                            y: y as i16,
                            width: (x - left) as u16,
                            height: 1,
                        });
                    }
                }
            }
            let kind = if self.composited {
                shape::SK::INPUT
            } else {
                shape::SK::BOUNDING
            };
            if mask.is_empty() {
                conn.shape_rectangles(
                    shape::SO::SET,
                    kind,
                    ClipOrdering::UNSORTED,
                    window,
                    0,
                    0,
                    &[],
                )?;
            }
            for (i, chunk) in mask.chunks(30000).enumerate() {
                conn.shape_rectangles(
                    if i == 0 {
                        shape::SO::SET
                    } else {
                        shape::SO::UNION
                    },
                    kind,
                    ClipOrdering::UNSORTED,
                    window,
                    0,
                    0,
                    chunk,
                )?;
            }
        }

        conn.clear_area(false, window, 0, 0, 0, 0)?;
        conn.flush()?;
        std::mem::swap(&mut self.front, &mut self.back);
        Ok(())
    }

    pub fn sample_alpha(&self) -> Result<u8> {
        let pixel = self
            .conn
            .get_image(
                ImageFormat::Z_PIXMAP,
                self.front,
                (self.size.0 / 2) as i16,
                (self.size.1 / 2) as i16,
                1,
                1,
                u32::MAX,
            )?
            .reply()?;
        Ok(pixel.data[3])
    }

    pub fn inspect(&self) -> Result<(i32, u32, u64)> {
        use std::hash::{DefaultHasher, Hasher};
        let geo = self.conn.get_geometry(self.window)?.reply()?;
        let image = self
            .conn
            .get_image(
                ImageFormat::Z_PIXMAP,
                self.front,
                0,
                0,
                self.size.0,
                self.size.1,
                u32::MAX,
            )?
            .reply()?;
        let mut hash = DefaultHasher::new();
        if !image.data.chunks_exact(4).any(|p| p == [0, 0, 0, 0])
            || !image.data.chunks_exact(4).any(|p| p[3] > 0)
        {
            return Err("Drag frame lacks transparent background or visible pixels".into());
        }
        hash.write(&image.data);
        Ok((i32::from(geo.x) - self.origin.0, self.window, hash.finish()))
    }

    pub fn contains(&self, x: i32, y: i32) -> Result<bool> {
        use shape::ConnectionExt as _;
        let kind = if self.composited {
            shape::SK::INPUT
        } else {
            shape::SK::BOUNDING
        };
        let reply = self.conn.shape_get_rectangles(self.window, kind)?.reply()?;
        Ok(reply.rectangles.iter().any(|r| {
            (0..i32::from(r.width)).contains(&(x - self.position.0 - i32::from(r.x)))
                && (0..i32::from(r.height)).contains(&(y - self.position.1 - i32::from(r.y)))
        }))
    }

    pub fn place(&mut self, header: &[u8]) -> Result<()> {
        let p = self
            .conn
            .translate_coordinates(self.parent, self.root, 0, 0)?
            .reply()?;
        let origin = (i32::from(p.dst_x), i32::from(p.dst_y));
        let x = i32::from_le_bytes(header[..4].try_into()?);
        let y = i32::from_le_bytes(header[4..8].try_into()?);
        if self.origin != origin || self.position != (x, y) {
            self.origin = origin;
            self.move_to(x, y)?;
        }
        Ok(())
    }

    pub fn move_to(&mut self, x: i32, y: i32) -> Result<()> {
        self.position = (x, y);
        self.conn.configure_window(
            self.window,
            &ConfigureWindowAux::new()
                .x(self.origin.0 + x)
                .y(self.origin.1 + y),
        )?;
        self.conn.flush()?;
        Ok(())
    }
}

impl Drop for Preview {
    fn drop(&mut self) {
        let _ = self.conn.destroy_window(self.window);
        let _ = self.conn.flush();
    }
}
