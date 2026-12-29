use rc_core::Track;
use std::sync::mpsc::Sender;

#[derive(Debug, Clone, Copy)]
pub enum MediaKeyEvent {
    Play,
    Pause,
    TogglePlayPause,
    Next,
    Previous,
    Stop,
}

#[cfg(target_os = "windows")]
mod imp {
    use super::MediaKeyEvent;
    use rc_core::Track;
    use std::sync::mpsc::Sender;
    use windows::Foundation::TypedEventHandler;
    use windows::Media::{
        MediaPlaybackStatus, MediaPlaybackType, SystemMediaTransportControls,
        SystemMediaTransportControlsButton, SystemMediaTransportControlsButtonPressedEventArgs,
    };
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::WinRT::ISystemMediaTransportControlsInterop;
    use windows::core::HSTRING;

    /// Нативная интеграция с Windows System Media Transport Controls (SMTC):
    /// отображает трек в системном оверлее громкости Windows 10/11 и перехватывает аппаратные медиа-клавиши.
    pub struct WindowsSmtc {
        controls: Option<SystemMediaTransportControls>,
    }

    // Безопасность: мы взаимодействуем с WinRT SMTC-прокси под внешним Mutex на выделенном потоке управления.
    unsafe impl Send for WindowsSmtc {}

    impl WindowsSmtc {
        pub fn empty() -> Self {
            Self { controls: None }
        }

        pub fn attach(hwnd_raw: isize, tx: Sender<MediaKeyEvent>) -> Self {
            if hwnd_raw == 0 {
                return Self::empty();
            }
            let controls = (|| -> windows::core::Result<SystemMediaTransportControls> {
                let interop: ISystemMediaTransportControlsInterop = windows::core::factory::<
                    SystemMediaTransportControls,
                    ISystemMediaTransportControlsInterop,
                >()?;
                let smtc: SystemMediaTransportControls =
                    unsafe { interop.GetForWindow(HWND(hwnd_raw as *mut _))? };

                smtc.SetIsEnabled(true)?;
                smtc.SetIsPlayEnabled(true)?;
                smtc.SetIsPauseEnabled(true)?;
                smtc.SetIsNextEnabled(true)?;
                smtc.SetIsPreviousEnabled(true)?;
                smtc.SetIsStopEnabled(true)?;
                smtc.SetPlaybackStatus(MediaPlaybackStatus::Closed)?;

                let tx_clone = tx.clone();
                let handler = TypedEventHandler::new(
                    move |_sender: windows::core::Ref<'_, SystemMediaTransportControls>,
                          args: windows::core::Ref<
                        '_,
                        SystemMediaTransportControlsButtonPressedEventArgs,
                    >| {
                        if let Some(a) = args.as_ref()
                            && let Ok(btn) = a.Button()
                        {
                            let ev = match btn {
                                SystemMediaTransportControlsButton::Play => {
                                    Some(MediaKeyEvent::Play)
                                }
                                SystemMediaTransportControlsButton::Pause => {
                                    Some(MediaKeyEvent::Pause)
                                }
                                SystemMediaTransportControlsButton::Next => {
                                    Some(MediaKeyEvent::Next)
                                }
                                SystemMediaTransportControlsButton::Previous => {
                                    Some(MediaKeyEvent::Previous)
                                }
                                SystemMediaTransportControlsButton::Stop => {
                                    Some(MediaKeyEvent::Stop)
                                }
                                _ => None,
                            };
                            if let Some(e) = ev {
                                let _ = tx_clone.send(e);
                            }
                        }
                        Ok(())
                    },
                );
                let _ = smtc.ButtonPressed(&handler);
                Ok(smtc)
            })()
            .ok();

            Self { controls }
        }

        pub fn update_metadata(&self, track: &Track, is_playing: bool) {
            let Some(ref smtc) = self.controls else {
                return;
            };
            let status = if is_playing {
                MediaPlaybackStatus::Playing
            } else {
                MediaPlaybackStatus::Paused
            };
            let _ = smtc.SetPlaybackStatus(status);
            if let Ok(updater) = smtc.DisplayUpdater() {
                let _ = updater.SetType(MediaPlaybackType::Music);
                if let Ok(music) = updater.MusicProperties() {
                    let _ = music.SetTitle(&HSTRING::from(track.title.as_str()));
                    let _ = music.SetArtist(&HSTRING::from(track.user.display_name()));
                    let _ = music.SetAlbumTitle(&HSTRING::from("Nimbus · SoundCloud"));
                }
                let _ = updater.Update();
            }
        }

        pub fn set_status(&self, is_playing: bool) {
            if let Some(ref smtc) = self.controls {
                let status = if is_playing {
                    MediaPlaybackStatus::Playing
                } else {
                    MediaPlaybackStatus::Paused
                };
                let _ = smtc.SetPlaybackStatus(status);
            }
        }
    }

    impl Drop for WindowsSmtc {
        fn drop(&mut self) {
            if let Some(ref smtc) = self.controls {
                let _ = smtc.SetPlaybackStatus(MediaPlaybackStatus::Closed);
                let _ = smtc.SetIsEnabled(false);
            }
        }
    }
}

#[cfg(not(target_os = "windows"))]
mod imp {
    use super::MediaKeyEvent;
    use rc_core::Track;
    use std::sync::mpsc::Sender;

    /// Cross-platform media controls stub for Linux/Unix.
    pub struct WindowsSmtc;

    impl WindowsSmtc {
        pub fn empty() -> Self {
            Self
        }

        pub fn attach(_hwnd_raw: isize, _tx: Sender<MediaKeyEvent>) -> Self {
            Self
        }

        pub fn update_metadata(&self, _track: &Track, _is_playing: bool) {}

        pub fn set_status(&self, _is_playing: bool) {}
    }
}

pub struct WindowsSmtc(imp::WindowsSmtc);

impl WindowsSmtc {
    pub fn empty() -> Self {
        Self(imp::WindowsSmtc::empty())
    }

    pub fn attach(hwnd_raw: isize, tx: Sender<MediaKeyEvent>) -> Self {
        Self(imp::WindowsSmtc::attach(hwnd_raw, tx))
    }

    pub fn update_metadata(&self, track: &Track, is_playing: bool) {
        self.0.update_metadata(track, is_playing);
    }

    pub fn set_status(&self, is_playing: bool) {
        self.0.set_status(is_playing);
    }
}
