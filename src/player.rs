use std::fs::File;
use std::path::Path;
use std::time::Duration;

use anyhow::{Context, Result, anyhow};

pub struct Playback {
    _stream: rodio::MixerDeviceSink,
    player: rodio::Player,
}

impl Playback {
    pub fn open(volume: f32) -> Result<Self> {
        let mut stream =
            rodio::DeviceSinkBuilder::open_default_sink().context("failed to open audio output")?;
        stream.log_on_drop(false);
        let player = rodio::Player::connect_new(stream.mixer());
        player.set_volume(volume.clamp(0.0, 1.0));
        Ok(Self {
            _stream: stream,
            player,
        })
    }

    pub fn play(&self, path: &Path) -> Result<()> {
        // Open and decode first so a broken file cannot stop the current track.
        let file =
            File::open(path).with_context(|| format!("failed to open {}", path.display()))?;
        let source = rodio::Decoder::try_from(file)
            .with_context(|| format!("failed to decode {}", path.display()))?;
        self.player.stop();
        self.player.append(source);
        self.player.play();
        Ok(())
    }

    pub fn pause(&self) {
        self.player.pause();
    }

    pub fn resume(&self) {
        self.player.play();
    }

    pub fn stop(&self) {
        self.player.stop();
    }

    pub fn seek(&self, position: Duration) -> Result<()> {
        self.player
            .try_seek(position)
            .map_err(|error| anyhow!("cannot seek: {error}"))
    }

    pub fn set_volume(&self, volume: f32) {
        self.player.set_volume(volume.clamp(0.0, 1.0));
    }

    pub fn is_paused(&self) -> bool {
        self.player.is_paused()
    }

    pub fn empty(&self) -> bool {
        self.player.empty()
    }

    pub fn position(&self) -> Duration {
        self.player.get_pos()
    }
}
