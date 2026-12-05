#![allow(unsafe_code)]

use std::sync::mpsc::Sender;
use std::time::Duration;

use souvlaki::{
    MediaControlEvent, MediaControls, MediaMetadata, MediaPlayback, MediaPosition, PlatformConfig,
    SeekDirection,
};

use crate::daemon::Status;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Action {
    Play,
    Pause,
    Toggle,
    Next,
    Previous,
    Stop,
    SeekBy(i64),
    SeekTo(u64),
    SetVolume(f32),
    Quit,
}

pub struct MediaSession {
    controls: MediaControls,
    last: Option<Snapshot>,
}

#[derive(PartialEq, Eq)]
struct Snapshot {
    path: Option<String>,
    state: String,
    position_seconds: u64,
    duration_ms: u64,
    volume: u32,
}

impl MediaSession {
    pub fn attach(sender: Sender<Action>) -> Option<Self> {
        #[cfg(windows)]
        let hwnd = match platform::window_handle() {
            Some(hwnd) => Some(hwnd),
            None => {
                eprintln!("media-player daemon: cannot create the media session window");
                return None;
            }
        };
        #[cfg(not(windows))]
        let hwnd = None;
        let config = PlatformConfig {
            display_name: "media-player",
            dbus_name: "mediaplayer",
            hwnd,
        };
        let mut controls = match MediaControls::new(config) {
            Ok(controls) => controls,
            Err(error) => {
                eprintln!("media-player daemon: media controls unavailable: {error}");
                return None;
            }
        };
        if let Err(error) = controls.attach(move |event| {
            if let Some(action) = map_event(event) {
                let _ = sender.send(action);
            }
        }) {
            eprintln!("media-player daemon: media controls unavailable: {error}");
            return None;
        }
        Some(Self {
            controls,
            last: None,
        })
    }

    pub fn update(&mut self, status: &Status) {
        let duration_ms = status
            .track
            .as_ref()
            .map(|track| track.duration_ms)
            .unwrap_or(0);
        let snapshot = Snapshot {
            path: status.track.as_ref().map(|track| track.path.clone()),
            state: status.state.clone(),
            position_seconds: status.position_ms / 1000,
            duration_ms,
            volume: status.volume.to_bits(),
        };
        if self.last.as_ref() == Some(&snapshot) {
            return;
        }

        match &status.track {
            Some(track) => {
                let _ = self.controls.set_metadata(MediaMetadata {
                    title: Some(&track.title),
                    artist: (!track.artist.is_empty()).then_some(track.artist.as_str()),
                    album: (!track.album.is_empty()).then_some(track.album.as_str()),
                    cover_url: None,
                    duration: (track.duration_ms > 0)
                        .then(|| Duration::from_millis(track.duration_ms)),
                });
            }
            None => {
                let _ = self.controls.set_metadata(MediaMetadata::default());
            }
        }

        let progress = Some(MediaPosition(Duration::from_millis(status.position_ms)));
        let playback = match status.state.as_str() {
            "playing" => MediaPlayback::Playing { progress },
            "paused" => MediaPlayback::Paused { progress },
            _ => MediaPlayback::Stopped,
        };
        let _ = self.controls.set_playback(playback);
        #[cfg(target_os = "linux")]
        let _ = self.controls.set_volume(status.volume as f64);

        self.last = Some(snapshot);
    }
}

fn map_event(event: MediaControlEvent) -> Option<Action> {
    Some(match event {
        MediaControlEvent::Play => Action::Play,
        MediaControlEvent::Pause => Action::Pause,
        MediaControlEvent::Toggle => Action::Toggle,
        MediaControlEvent::Next => Action::Next,
        MediaControlEvent::Previous => Action::Previous,
        MediaControlEvent::Stop => Action::Stop,
        MediaControlEvent::Seek(direction) => Action::SeekBy(match direction {
            SeekDirection::Forward => 10_000,
            SeekDirection::Backward => -10_000,
        }),
        MediaControlEvent::SeekBy(direction, duration) => {
            let millis = i64::try_from(duration.as_millis()).unwrap_or(i64::MAX);
            Action::SeekBy(match direction {
                SeekDirection::Forward => millis,
                SeekDirection::Backward => -millis,
            })
        }
        MediaControlEvent::SetPosition(MediaPosition(position)) => {
            Action::SeekTo(u64::try_from(position.as_millis()).unwrap_or(0))
        }
        MediaControlEvent::SetVolume(volume) => Action::SetVolume(volume as f32),
        MediaControlEvent::Quit => Action::Quit,
        _ => return None,
    })
}

/// Pump Win32 messages so the hidden window can receive media commands.
pub fn pump() {
    platform::pump();
}

#[cfg(windows)]
mod platform {
    use std::ffi::c_void;

    use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DispatchMessageW, HWND_MESSAGE, MSG, PM_REMOVE,
        PeekMessageW, RegisterClassW, TranslateMessage, WINDOW_EX_STYLE, WINDOW_STYLE, WNDCLASSW,
    };
    use windows::core::w;

    unsafe extern "system" fn window_proc(
        hwnd: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
    }

    pub fn window_handle() -> Option<*mut c_void> {
        unsafe {
            let module = GetModuleHandleW(None).ok()?;
            let class_name = w!("media-player-media-session");
            let class = WNDCLASSW {
                lpfnWndProc: Some(window_proc),
                hInstance: HINSTANCE(module.0),
                lpszClassName: class_name,
                ..Default::default()
            };
            RegisterClassW(&class);
            let window = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                class_name,
                w!("media-player"),
                WINDOW_STYLE(0),
                0,
                0,
                0,
                0,
                Some(HWND_MESSAGE),
                None,
                Some(HINSTANCE(module.0)),
                None,
            )
            .ok()?;
            Some(window.0)
        }
    }

    pub fn pump() {
        unsafe {
            let mut message = MSG::default();
            while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
    }
}

#[cfg(not(windows))]
mod platform {
    pub fn pump() {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_transport_events() {
        assert_eq!(map_event(MediaControlEvent::Play), Some(Action::Play));
        assert_eq!(map_event(MediaControlEvent::Pause), Some(Action::Pause));
        assert_eq!(map_event(MediaControlEvent::Toggle), Some(Action::Toggle));
        assert_eq!(map_event(MediaControlEvent::Next), Some(Action::Next));
        assert_eq!(
            map_event(MediaControlEvent::Previous),
            Some(Action::Previous)
        );
        assert_eq!(map_event(MediaControlEvent::Stop), Some(Action::Stop));
        assert_eq!(map_event(MediaControlEvent::Quit), Some(Action::Quit));
    }

    #[test]
    fn maps_seek_events() {
        assert_eq!(
            map_event(MediaControlEvent::Seek(SeekDirection::Forward)),
            Some(Action::SeekBy(10_000))
        );
        assert_eq!(
            map_event(MediaControlEvent::SeekBy(
                SeekDirection::Backward,
                Duration::from_secs(5)
            )),
            Some(Action::SeekBy(-5_000))
        );
        assert_eq!(
            map_event(MediaControlEvent::SetPosition(MediaPosition(
                Duration::from_secs(7)
            ))),
            Some(Action::SeekTo(7_000))
        );
        assert_eq!(
            map_event(MediaControlEvent::SetVolume(0.5)),
            Some(Action::SetVolume(0.5))
        );
    }
}
