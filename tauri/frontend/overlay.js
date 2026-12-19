import { bubblePath, FRAME_INK, FRAME_SHADOW, FRAME_SHADOW_ALPHA } from '/dsh-closure/assets/src/ui/bubble-frame.js'

// CEF's 24-bit X11 child draws only the UI. The pet always uses one ARGB
// window so the compositor receives the silhouette and color in one frame.
if (new URLSearchParams(location.search).has('linux')) {
  const mask = document.createElement('canvas')
  const ctx = mask.getContext('2d', { willReadFrequently: true })
  let pending = false
  let lastShape
  let bitmap
  let framePacket
  let uploading = false
  let moving = false
  let drag = null
  const invoke = window.__TAURI__.core.invoke

  // Position updates carry only two coordinates. Coalesce pointer events
  // independently of frame uploads so a slow paint cannot queue stale moves.
  async function move() {
    if (moving || !drag?.dirty) return
    moving = true
    drag.dirty = false
    try {
      await invoke('drag_preview', new Int32Array([drag.x, drag.y]).buffer)
    } catch (error) {
      console.error(error)
      drag = null
    } finally {
      moving = false
      move()
    }
  }

  function encodeFrame(packet, { x, y }, w, h, pixels, opacity) {
    if (packet?.byteLength !== 16 + pixels.length) packet = new ArrayBuffer(16 + pixels.length)
    new Int32Array(packet, 0, 4).set([x, y, w, h])
    const bgra = new Uint8ClampedArray(packet, 16)
    for (let i = 0; i < pixels.length; i += 4) {
      const alpha = pixels[i + 3] * opacity / 255
      bgra[i] = pixels[i + 2] * alpha
      bgra[i + 1] = pixels[i + 1] * alpha
      bgra[i + 2] = pixels[i] * alpha
      bgra[i + 3] = alpha * 255
    }
    return packet
  }

  async function paint() {
    if (uploading || !bitmap) return
    const target = drag || bitmap
    uploading = true
    try {
      const { pixels, w, h, canvas } = bitmap
      // Only one upload can be in flight, so reuse the buffer between frames.
      framePacket = encodeFrame(framePacket, target, w, h, pixels, Number(canvas.style.opacity || 1))
      await invoke('drag_preview', framePacket)
      move()
    } catch (error) {
      console.error(error)
      if (drag === target) drag = null
    } finally {
      uploading = false
    }
  }

  window.closureCompanion.movePreview = ({ x, y }) => {
    drag ??= {}
    drag.x = Math.round(x * devicePixelRatio)
    drag.y = Math.round(y * devicePixelRatio)
    drag.dirty = true
    move()
  }
  window.closureCompanion.endPreview = () => { drag = null }

  window.closureCompanion.petPointer = (kind, button, x, y) => {
    const canvas = document.querySelector('#dsh-closure-pet canvas')
    if (!canvas || (button === 3 && kind === 1)) return
    const type = kind === 2 ? 'pointermove' : kind === 1 ? 'pointerup' : button === 3 ? 'contextmenu' : 'pointerdown'
    canvas.dispatchEvent(new PointerEvent(type, {
      pointerId: 1, pointerType: 'mouse', bubbles: true, cancelable: true,
      clientX: x / devicePixelRatio, clientY: y / devicePixelRatio,
      button: kind === 2 ? -1 : button - 1, buttons: kind === 1 ? 0 : [0, 1, 4, 2][button],
    }))
  }

  function scan(spans, element, paint) {
    if (!element || (!(element instanceof HTMLCanvasElement) && !element.checkVisibility({ opacityProperty: true }))) return
    const rect = element.getBoundingClientRect()
    const x = Math.round(rect.x * devicePixelRatio)
    const y = Math.round(rect.y * devicePixelRatio)
    const w = Math.round(rect.width * devicePixelRatio)
    const h = Math.round(rect.height * devicePixelRatio)
    if (!w || !h) return
    if (!paint) {
      spans.push([x, y, w, h])
      return
    }
    if (mask.width !== w) mask.width = w
    if (mask.height !== h) mask.height = h
    ctx.clearRect(0, 0, w, h)
    ctx.save()
    paint(ctx, w, h)
    ctx.restore()
    if (element instanceof HTMLCanvasElement) {
      const panel = document.getElementById('dsh-closure-pet-settings')
      if (panel?.checkVisibility({ opacityProperty: true })) {
        const p = panel.getBoundingClientRect()
        ctx.clearRect(Math.round(p.left * devicePixelRatio) - x, Math.round(p.top * devicePixelRatio) - y,
          Math.round(p.width * devicePixelRatio), Math.round(p.height * devicePixelRatio))
      }
      bitmap = { pixels: ctx.getImageData(0, 0, w, h).data, x, y, w, h, canvas: element }
      return
    }
    const pixels = ctx.getImageData(0, 0, w, h).data
    for (let row = 0; row < h; row++) {
      let start = -1
      for (let col = 0; col <= w; col++) {
        if (col < w && pixels[4 * (row * w + col) + 3] >= 96) {
          if (start < 0) start = col
        } else if (start >= 0) {
          spans.push([x + start, y + row, col - start, 1])
          start = -1
        }
      }
    }
  }

  const badgePaths = new WeakMap()
  function drawBadge(c, badge, row, cursor) {
    const box = badge.viewBox.baseVal
    const rect = badge.getBoundingClientRect()
    c.save()
    c.translate(rect.left - row.left, rect.top - row.top)
    c.scale(rect.width / box.width, rect.height / box.height)
    c.translate(-box.x, -box.y)
    for (const path of badge.children) {
      if (!badgePaths.has(path)) badgePaths.set(path, new Path2D(path.getAttribute('d')))
      c.fillStyle = path.getAttribute('fill')
      c.globalAlpha = path === badge.lastElementChild ? cursor : 1
      c.fill(badgePaths.get(path))
    }
    c.restore()
  }

  function drawStatusBox(c, bar, row, style, rect) {
    const w = Math.round(rect.width) - FRAME_SHADOW - 2
    const h = Math.round(rect.height) - FRAME_SHADOW - 2
    const frame = new Path2D(bubblePath(w, h, 6))
    c.save()
    c.translate(Math.round(rect.left - row.left) + 1, Math.round(rect.top - row.top) + 1)
    c.save()
    c.translate(FRAME_SHADOW, FRAME_SHADOW)
    c.globalAlpha = FRAME_SHADOW_ALPHA
    c.fillStyle = '#000'
    c.fill(frame)
    c.restore()
    c.fillStyle = style.backgroundColor
    c.fill(frame)
    c.lineWidth = 2
    c.strokeStyle = FRAME_INK
    c.stroke(frame)
    c.clip(frame)
    c.fillStyle = FRAME_INK
    c.font = style.fontSize + ' ' + style.fontFamily
    c.textBaseline = 'middle'
    c.textAlign = 'center'
    // Keep the label stable while the frame overshoots its final width.
    const width = parseFloat(bar.style.width)
    const lines = bar.textContent.split('\n')
    const lineHeight = parseFloat(style.lineHeight)
    lines.forEach((line, i) => {
      if (c.measureText(line).width > width + 1) {
        const chars = Array.from(line)
        while (chars.length && c.measureText(chars.join('') + '…').width > width) chars.pop()
        line = chars.join('') + '…'
      }
      c.fillText(line, w / 2, h / 2 + (i - (lines.length - 1) / 2) * lineHeight)
    })
    c.restore()
  }

  // CEF's 24-bit window cannot blend with the desktop. Send the status bar
  // to a click-through ARGB window, reusing its pixels while dragging.
  let statusFrame
  let statusPending = false
  const statusCanvas = document.createElement('canvas')
  const statusCtx = statusCanvas.getContext('2d', { willReadFrequently: true })
  async function paintStatus(bar, panel) {
    if (statusPending) return
    let next, packet
    const rect = bar?.parentElement.getBoundingClientRect()
    const menu = panel?.getBoundingClientRect()
    const covered = menu?.width && rect && menu.left < rect.right && menu.right > rect.left &&
      menu.top < rect.bottom && menu.bottom > rect.top
    if (covered || !rect?.width || !rect.height || bar.style.opacity === '0') {
      if (!statusFrame) return
      packet = new ArrayBuffer(0)
    } else {
      const d = devicePixelRatio
      const [x, y, w, h] = [rect.x, rect.y, rect.width, rect.height].map(n => Math.round(n * d))
      const style = getComputedStyle(bar)
      const badge = document.getElementById('dsh-closure-pet-working')
      const cursor = badge.checkVisibility() ? Number(getComputedStyle(badge.lastElementChild).opacity) : null
      // Keep the native window fixed and redraw just the changing geometry inside it.
      const box = bar.getBoundingClientRect()
      const key = [w, h, d, cursor, bar.hidden, Math.round(box.left - rect.left), Math.round(box.width),
        Math.round(box.height), style.fontSize, style.backgroundColor, style.opacity, document.fonts.status, bar.textContent].join('|')
      next = { x, y, key }
      if (statusFrame?.key === key) {
        if (statusFrame.x === x && statusFrame.y === y) return
        packet = new Int32Array([x, y]).buffer
      } else {
        statusCanvas.width = w
        statusCanvas.height = h
        const c = statusCtx
        c.scale(d, d)
        if (cursor !== null) drawBadge(c, badge, rect, cursor)
        if (!bar.hidden) drawStatusBox(c, bar, rect, style, box)
        packet = encodeFrame(null, next, w, h, c.getImageData(0, 0, w, h).data, Number(style.opacity))
      }
    }
    statusPending = true
    try {
      await invoke('status_preview', packet)
      statusFrame = next
    } catch (error) {
      statusFrame = undefined
      console.error(error)
    } finally {
      statusPending = false
    }
  }
  document.addEventListener('visibilitychange', () => { statusFrame = undefined })

  if (new URLSearchParams(location.search).has('smoke')) {
    window.closureCompanion.statusCanvas = statusCanvas
  }

  window.closureCompanion.clipOverlay = canvas => {
    if (document.hidden || uploading) return
    canvas.style.visibility = 'hidden'
    bitmap = null
    const spans = []
    scan(spans, canvas, (ctx, w, h) => {
      const transform = getComputedStyle(canvas).transform
      if (transform !== 'none' && new DOMMatrix(transform).a < 0) ctx.setTransform(-1, 0, 0, 1, w, 0)
      ctx.drawImage(canvas, 0, 0, w, h)
    })
    paint()
    if (pending) return
    // Only the panel receives input on the CEF window.
    const panel = document.getElementById('dsh-closure-pet-settings')
    scan(spans, panel)
    const interactive = spans.length
    paintStatus(document.getElementById('dsh-closure-pet-status'), panel)
    for (const id of ['dsh-closure-pet-progress', 'dsh-closure-pet-bubble']) {
      const bubble = document.getElementById(id)
      scan(spans, bubble, (ctx, w, h) => {
        const path = bubble.querySelector('path:last-child')
        if (!path) return
        ctx.scale(w / bubble.offsetWidth, h / bubble.offsetHeight)
        const outline = new Path2D(path.getAttribute('d'))
        ctx.fill(outline)
        ctx.lineWidth = 2
        ctx.stroke(outline)
      })
    }
    scan(spans, document.getElementById('dsh-closure-pet-sticker'))
    const key = JSON.stringify([interactive, spans])
    if (key === lastShape) return
    pending = true
    window.__TAURI__.core.invoke('clip_overlay', { spans, interactive })
      .then(() => { lastShape = key }).catch(console.error).finally(() => { pending = false })
  }
}
