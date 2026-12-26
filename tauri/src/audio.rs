use std::{
    io::Cursor,
    sync::mpsc::{self, SyncSender},
    thread,
};

use lewton::inside_ogg::OggStreamReader;
use rodio::{buffer::SamplesBuffer, mixer::Mixer, OutputStream, OutputStreamBuilder, Sink, Source};
use tauri::{AppHandle, State};
use tokio::sync::oneshot;

pub struct Audio(SyncSender<Command>);

enum Command {
    Effect {
        name: String,
        volume: f32,
        result: oneshot::Sender<Result<(), String>>,
    },
    Play {
        path: String,
        volume: f32,
        request: u64,
        result: oneshot::Sender<Result<f64, String>>,
    },
    Stop(u64),
    Volume(u64, f32),
}

#[derive(Default)]
struct Player {
    effects: std::collections::HashMap<String, SamplesBuffer>,
    stream: Option<OutputStream>,
    playing: Option<Sink>,
    request: u64,
}

impl Player {
    fn stop(&mut self) {
        if let Some(playing) = self.playing.take() {
            playing.stop();
        }
    }

    fn load(app: &AppHandle, path: &str) -> Result<SamplesBuffer, String> {
        let asset = app
            .asset_resolver()
            .get(path.into())
            .ok_or("音频文件不存在。")?;
        Self::decode(&asset.bytes)
    }

    fn decode(bytes: &[u8]) -> Result<SamplesBuffer, String> {
        let mut decoder =
            OggStreamReader::new(Cursor::new(bytes)).map_err(|error| error.to_string())?;
        let channels = decoder.ident_hdr.audio_channels.into();
        let rate = decoder.ident_hdr.audio_sample_rate;
        let mut samples = Vec::new();
        while let Some(packet) = decoder
            .read_dec_packet_itl()
            .map_err(|error| error.to_string())?
        {
            samples.extend(packet.into_iter().map(|sample| f32::from(sample) / 32768.0));
        }
        if samples.is_empty() {
            return Err("文件没有音频数据。".into());
        }
        Ok(SamplesBuffer::new(channels, rate, samples))
    }

    fn mixer(&mut self) -> Result<&Mixer, String> {
        if self.stream.is_none() {
            self.stream = Some(
                OutputStreamBuilder::open_default_stream().map_err(|error| error.to_string())?,
            );
        }
        Ok(self.stream.as_ref().unwrap().mixer())
    }

    fn effect(&mut self, app: &AppHandle, name: String, volume: f32) -> Result<(), String> {
        let buffer = match self.effects.entry(name) {
            std::collections::hash_map::Entry::Occupied(entry) => entry.get().clone(),
            std::collections::hash_map::Entry::Vacant(entry) => {
                let path = format!("dsh-closure/assets/audio/{}.ogg", entry.key());
                entry.insert(Self::load(app, &path)?).clone()
            }
        };
        Self::mix_effect(self.mixer()?, buffer, volume);
        Ok(())
    }

    fn mix_effect(mixer: &Mixer, buffer: SamplesBuffer, volume: f32) {
        // Effects mix independently of the replaceable voice sink.
        mixer.add(buffer.amplify(volume));
    }

    fn play(&mut self, app: &AppHandle, path: &str, volume: f32) -> Result<f64, String> {
        let buffer = Self::load(app, path)?;
        let duration = buffer.total_duration().unwrap().as_secs_f64() * 1000.0;
        let sink = Sink::connect_new(self.mixer()?);
        sink.set_volume(volume);
        sink.append(buffer);
        self.playing = Some(sink);
        Ok(duration)
    }
}

impl Audio {
    pub fn start(app: AppHandle) -> Self {
        let (sender, receiver) = mpsc::sync_channel(16);
        thread::spawn(move || {
            let mut player = Player::default();
            while let Ok(command) = receiver.recv() {
                match command {
                    Command::Effect {
                        name,
                        volume,
                        result,
                    } => {
                        let _ = result.send(player.effect(&app, name, volume));
                    }
                    Command::Play {
                        path,
                        volume,
                        request,
                        result,
                    } => {
                        let outcome = if request < player.request {
                            Err("语音已被替换。".into())
                        } else {
                            player.request = request;
                            player.stop();
                            player.play(&app, &path, volume)
                        };
                        let _ = result.send(outcome);
                    }
                    Command::Stop(request) if request > player.request => {
                        player.request = request;
                        player.stop();
                    }
                    Command::Volume(request, volume) if request == player.request => {
                        if let Some(playing) = &player.playing {
                            playing.set_volume(volume);
                        }
                    }
                    _ => {}
                }
            }
        });
        Self(sender)
    }

    fn send(&self, command: Command) -> Result<(), String> {
        self.0.try_send(command).map_err(|error| error.to_string())
    }
}

#[tauri::command]
pub async fn play_sound(audio: State<'_, Audio>, name: String, volume: f32) -> Result<(), String> {
    if !matches!(name.as_str(), "click" | "fail" | "coin" | "turnfail") || !volume.is_finite() {
        return Err("音效参数无效。".into());
    }
    let (result, finished) = oneshot::channel();
    audio.send(Command::Effect {
        name,
        volume: volume.clamp(0.0, 1.0),
        result,
    })?;
    finished.await.map_err(|error| error.to_string())?
}

#[tauri::command]
pub async fn play_voice(
    audio: State<'_, Audio>,
    language: String,
    id: String,
    volume: f32,
    request: u64,
) -> Result<f64, String> {
    if !matches!(language.as_str(), "zh" | "ja" | "en" | "ko")
        || id.is_empty()
        || id.len() > 32
        || !id
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
        || !volume.is_finite()
    {
        return Err("语音参数无效。".into());
    }
    let (result, finished) = oneshot::channel();
    audio.send(Command::Play {
        path: format!("dsh-closure/assets/audio/voice/{language}/{id}.ogg"),
        volume: volume.clamp(0.0, 1.0),
        request,
        result,
    })?;
    finished.await.map_err(|error| error.to_string())?
}

#[tauri::command]
pub fn stop_voice(audio: State<'_, Audio>, request: u64) -> Result<(), String> {
    audio.send(Command::Stop(request))
}

#[tauri::command]
pub fn voice_volume(audio: State<'_, Audio>, volume: f32, request: u64) -> Result<(), String> {
    if !volume.is_finite() {
        return Err("音量无效。".into());
    }
    audio.send(Command::Volume(request, volume.clamp(0.0, 1.0)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn effects_decode_and_mix_independently_of_voice() {
        let load = |name: &str| {
            let bytes = std::fs::read(format!(
                "../shared/companion/upstream/assets/audio/{name}.ogg"
            ))
            .unwrap();
            let clip = Player::decode(&bytes).unwrap();
            assert!(clip.clone().any(|sample| sample.abs() > 0.01), "{name}");
            clip
        };
        for name in ["click", "fail", "turnfail"] {
            load(name);
        }
        let coin = load("coin");
        let (mixer, mut output) = rodio::mixer::mixer(coin.channels(), coin.sample_rate());
        let voice = Sink::connect_new(&mixer);
        voice.append(coin.clone());
        voice.set_volume(0.0);
        let mut player = Player {
            playing: Some(voice),
            ..Default::default()
        };
        Player::mix_effect(&mixer, coin.clone(), 0.25);
        Player::mix_effect(&mixer, coin.clone(), 0.5);
        for (index, sample) in coin.enumerate() {
            if index == 1024 {
                player.stop();
            }
            assert!((output.next().unwrap() - sample * 0.75).abs() < 1e-6);
        }
    }
}
