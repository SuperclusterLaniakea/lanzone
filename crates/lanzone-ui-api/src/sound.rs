//! 提示音触发策略：桌面与 Android 共用同一套事件→音效映射。
//!
//! 只针对「入站」事件触发，避免自己发消息/传文件时重复响铃。

pub use lanzone_platform::sound::SoundKind;

use crate::UiEvent;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SoundCue {
    /// 播放提示音；Call/Video 为循环铃声，接听或挂断后由 StopRingtone 停止。
    Play(SoundKind),
    /// 停止正在响的来电铃声。
    StopRingtone,
}

/// 根据 UI 事件决定是否需要音效；返回 `None` 表示静默。
pub fn sound_cue_for_event(ev: &UiEvent) -> Option<SoundCue> {
    match ev {
        UiEvent::TextReceived { .. }
        | UiEvent::ChatAttachmentReceived { .. }
        | UiEvent::GroupTextReceived { .. }
        | UiEvent::GroupChatTextReceived { .. } => Some(SoundCue::Play(SoundKind::Message)),

        UiEvent::CallInviteReceived { video, .. } => {
            Some(SoundCue::Play(if *video { SoundKind::Video } else { SoundKind::Call }))
        }
        UiEvent::MeetingInviteReceived { video, .. } => {
            Some(SoundCue::Play(if *video { SoundKind::Video } else { SoundKind::Call }))
        }

        UiEvent::TransferCompleted { .. }
        | UiEvent::GuestUploaded { .. }
        | UiEvent::FileRequestResultReceived { ok: true, .. } => {
            Some(SoundCue::Play(SoundKind::Transfer))
        }

        UiEvent::CallAccepted { .. }
        | UiEvent::CallStarted { .. }
        | UiEvent::CallDeclined { .. }
        | UiEvent::CallEnded { .. }
        | UiEvent::CallRejected { .. }
        | UiEvent::MeetingInviteDeclined { .. } => Some(SoundCue::StopRingtone),

        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lanzone_core::protocol::ChatAttachment;

    fn sample(kind: &str) -> UiEvent {
        match kind {
            "text" => UiEvent::TextReceived {
                from: "a".into(), nickname: "A".into(), text: "hi".into(), ts: 1,
            },
            "attachment" => UiEvent::ChatAttachmentReceived {
                from: "a".into(), nickname: "A".into(),
                attachment: ChatAttachment {
                    kind: "image".into(), name: "p.png".into(), size: 10,
                    mime: Some("image/png".into()), data_b64: None, remote_path: None,
                },
                ts: 1,
            },
            "group" => UiEvent::GroupTextReceived {
                from: "a".into(), nickname: "A".into(), text: "hi".into(), ts: 1,
            },
            "audio_invite" => UiEvent::CallInviteReceived {
                from: "a".into(), session_id: "s".into(), video: false, screen_share: false,
            },
            "video_invite" => UiEvent::CallInviteReceived {
                from: "a".into(), session_id: "s".into(), video: true, screen_share: false,
            },
            "meeting" => UiEvent::MeetingInviteReceived {
                meeting_id: "m".into(), host: "a".into(), title: "t".into(),
                members: vec![], video: true,
            },
            "transfer" => UiEvent::TransferCompleted {
                transfer_id: "t".into(), saved_paths: vec![],
            },
            "guest" => UiEvent::GuestUploaded {
                filename: "f".into(), path: std::path::PathBuf::from("f"), size: 1, from_ip: "127.0.0.1".into(),
            },
            "file_ok" => UiEvent::FileRequestResultReceived {
                from: "a".into(), nickname: "A".into(), request_id: "r".into(),
                ok: true, message: String::new(),
            },
            "file_bad" => UiEvent::FileRequestResultReceived {
                from: "a".into(), nickname: "A".into(), request_id: "r".into(),
                ok: false, message: "err".into(),
            },
            "accepted" => UiEvent::CallAccepted { peer: "a".into(), session_id: "s".into() },
            "declined" => UiEvent::CallDeclined { peer: "a".into(), session_id: "s".into() },
            "ended" => UiEvent::CallEnded { from: "a".into(), session_id: "s".into() },
            _ => UiEvent::ChatActivity { peer: "a".into(), ts: 1 },
        }
    }

    #[test]
    fn sound_cues_match_incoming_events() {
        assert_eq!(sound_cue_for_event(&sample("text")), Some(SoundCue::Play(SoundKind::Message)));
        assert_eq!(sound_cue_for_event(&sample("attachment")), Some(SoundCue::Play(SoundKind::Message)));
        assert_eq!(sound_cue_for_event(&sample("group")), Some(SoundCue::Play(SoundKind::Message)));
        assert_eq!(sound_cue_for_event(&sample("audio_invite")), Some(SoundCue::Play(SoundKind::Call)));
        assert_eq!(sound_cue_for_event(&sample("video_invite")), Some(SoundCue::Play(SoundKind::Video)));
        assert_eq!(sound_cue_for_event(&sample("meeting")), Some(SoundCue::Play(SoundKind::Video)));
        assert_eq!(sound_cue_for_event(&sample("transfer")), Some(SoundCue::Play(SoundKind::Transfer)));
        assert_eq!(sound_cue_for_event(&sample("guest")), Some(SoundCue::Play(SoundKind::Transfer)));
        assert_eq!(sound_cue_for_event(&sample("file_ok")), Some(SoundCue::Play(SoundKind::Transfer)));
        assert_eq!(sound_cue_for_event(&sample("file_bad")), None);
        assert_eq!(sound_cue_for_event(&sample("accepted")), Some(SoundCue::StopRingtone));
        assert_eq!(sound_cue_for_event(&sample("declined")), Some(SoundCue::StopRingtone));
        assert_eq!(sound_cue_for_event(&sample("ended")), Some(SoundCue::StopRingtone));
        assert_eq!(sound_cue_for_event(&sample("other")), None);
    }
}
