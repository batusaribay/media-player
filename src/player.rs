use std::fs::File;
use std::path::Path;

use anyhow::{Context, Result};

pub fn play(path: &Path, volume: f32) -> Result<()> {
    let mut stream =
        rodio::DeviceSinkBuilder::open_default_sink().context("failed to open audio output")?;
    stream.log_on_drop(false);
    let player = rodio::Player::connect_new(stream.mixer());
    let file = File::open(path).with_context(|| format!("failed to open {}", path.display()))?;
    let source = rodio::Decoder::try_from(file)
        .with_context(|| format!("failed to decode {}", path.display()))?;

    player.set_volume(volume.clamp(0.0, 1.0));
    player.append(source);
    player.sleep_until_end();
    Ok(())
}
