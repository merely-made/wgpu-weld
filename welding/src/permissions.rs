use std::collections::HashMap;
use std::sync::Mutex;

pub type PermissionId = u32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum PermissionKind {
    Camera,
    Microphone,
    Geolocation,
    Notifications,
    Clipboard,
    MidiSysex,
    PointerLock,
    KeyboardLock,
    IdleDetection,
    LocalFonts,
    StorageAccess,
    ProtectedMediaIdentifier,
    DesktopAudioCapture,
    DesktopVideoCapture,
    Other(u32),
}

#[allow(non_upper_case_globals)]
impl PermissionKind {
    #[deprecated(since = "0.16.0", note = "renamed to `Camera`")]
    pub const CameraStream: Self = Self::Camera;
    #[deprecated(since = "0.16.0", note = "renamed to `Microphone`")]
    pub const MicStream: Self = Self::Microphone;
}

const CAMERA_STREAM: u32 = 1 << 2;
const CLIPBOARD: u32 = 1 << 4;
const LOCAL_FONTS: u32 = 1 << 7;
const GEOLOCATION: u32 = 1 << 8;
const IDLE_DETECTION: u32 = 1 << 11;
const MIC_STREAM: u32 = 1 << 12;
const MIDI_SYSEX: u32 = 1 << 13;
const NOTIFICATIONS: u32 = 1 << 15;
const KEYBOARD_LOCK: u32 = 1 << 16;
const POINTER_LOCK: u32 = 1 << 17;
const PROTECTED_MEDIA_IDENTIFIER: u32 = 1 << 18;
const STORAGE_ACCESS: u32 = 1 << 20;

pub(crate) fn decode(mask: u32) -> Vec<PermissionKind> {
    let mut out = Vec::new();
    let mut seen = 0u32;
    for (bit, kind) in [
        (CAMERA_STREAM, PermissionKind::Camera),
        (MIC_STREAM, PermissionKind::Microphone),
        (GEOLOCATION, PermissionKind::Geolocation),
        (NOTIFICATIONS, PermissionKind::Notifications),
        (CLIPBOARD, PermissionKind::Clipboard),
        (MIDI_SYSEX, PermissionKind::MidiSysex),
        (POINTER_LOCK, PermissionKind::PointerLock),
        (KEYBOARD_LOCK, PermissionKind::KeyboardLock),
        (LOCAL_FONTS, PermissionKind::LocalFonts),
        (IDLE_DETECTION, PermissionKind::IdleDetection),
        (STORAGE_ACCESS, PermissionKind::StorageAccess),
        (
            PROTECTED_MEDIA_IDENTIFIER,
            PermissionKind::ProtectedMediaIdentifier,
        ),
    ] {
        if mask & bit != 0 {
            out.push(kind);
            seen |= bit;
        }
    }
    let mut rest = mask & !seen;
    while rest != 0 {
        let bit = rest.isolate_lowest_one();
        out.push(PermissionKind::Other(bit));
        rest &= !bit;
    }
    out
}

const MEDIA_DEVICE_AUDIO: u32 = 1 << 0;
const MEDIA_DEVICE_VIDEO: u32 = 1 << 1;
const MEDIA_DESKTOP_AUDIO: u32 = 1 << 2;
const MEDIA_DESKTOP_VIDEO: u32 = 1 << 3;

pub(crate) fn decode_media(mask: u32) -> Vec<PermissionKind> {
    let mut out = Vec::new();
    let mut seen = 0u32;
    for (bit, kind) in [
        (MEDIA_DEVICE_AUDIO, PermissionKind::Microphone),
        (MEDIA_DEVICE_VIDEO, PermissionKind::Camera),
        (MEDIA_DESKTOP_AUDIO, PermissionKind::DesktopAudioCapture),
        (MEDIA_DESKTOP_VIDEO, PermissionKind::DesktopVideoCapture),
    ] {
        if mask & bit != 0 {
            out.push(kind);
            seen |= bit;
        }
    }
    let mut rest = mask & !seen;
    while rest != 0 {
        let bit = rest.isolate_lowest_one();
        out.push(PermissionKind::Other(bit));
        rest &= !bit;
    }
    out
}

pub(crate) enum Pending {
    #[cfg(feature = "cef-runtime")]
    Prompt(cef::PermissionPromptCallback),
    #[cfg(feature = "cef-runtime")]
    Media(cef::MediaAccessCallback, u32),
    #[cfg(not(feature = "cef-runtime"))]
    Unwired,
}

#[derive(Default)]
pub(crate) struct Permissions {
    inner: Mutex<Inner>,
}

#[derive(Default)]
struct Inner {
    next_id: PermissionId,
    enabled: bool,
    pending: HashMap<PermissionId, Pending>,
}

impl Permissions {
    pub(crate) fn set_enabled(&self, enabled: bool) {
        crate::callback_lock(&self.inner).enabled = enabled;
    }

    pub(crate) fn is_enabled(&self) -> bool {
        crate::callback_lock(&self.inner).enabled
    }

    pub(crate) fn next_id(&self) -> PermissionId {
        let mut inner = crate::callback_lock(&self.inner);
        inner.next_id = inner.next_id.wrapping_add(1);
        inner.next_id
    }

    pub(crate) fn hold(&self, id: PermissionId, pending: Pending) {
        crate::callback_lock(&self.inner)
            .pending
            .insert(id, pending);
    }

    pub(crate) fn take(&self, id: PermissionId) -> Option<Pending> {
        crate::callback_lock(&self.inner).pending.remove(&id)
    }

    #[allow(dead_code)]
    pub(crate) fn outstanding(&self) -> usize {
        crate::callback_lock(&self.inner).pending.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bits_seen_from_a_real_page_decode() {
        assert_eq!(decode(0x100), vec![PermissionKind::Geolocation]);
        assert_eq!(decode(1 << 15), vec![PermissionKind::Notifications]);
        assert_eq!(decode(1 << 2), vec![PermissionKind::Camera]);
    }

    #[test]
    fn several_at_once_all_come_back() {
        let got = decode(GEOLOCATION | NOTIFICATIONS | CAMERA_STREAM);
        assert_eq!(got.len(), 3);
        assert!(got.contains(&PermissionKind::Geolocation));
        assert!(got.contains(&PermissionKind::Notifications));
        assert!(got.contains(&PermissionKind::Camera));
    }

    #[test]
    fn an_unnamed_bit_is_reported_not_dropped() {
        let odd = 1 << 30;
        assert_eq!(decode(odd), vec![PermissionKind::Other(odd)]);
        let got = decode(GEOLOCATION | odd);
        assert_eq!(
            got.len(),
            2,
            "a known bit swallowed the unknown one: {got:?}"
        );
        assert!(got.contains(&PermissionKind::Other(odd)));
    }

    #[test]
    fn every_named_bit_is_distinct() {
        let named = [
            CAMERA_STREAM,
            MIC_STREAM,
            GEOLOCATION,
            NOTIFICATIONS,
            CLIPBOARD,
            MIDI_SYSEX,
            POINTER_LOCK,
            KEYBOARD_LOCK,
            LOCAL_FONTS,
            IDLE_DETECTION,
            STORAGE_ACCESS,
            PROTECTED_MEDIA_IDENTIFIER,
        ];
        let mut seen = named.to_vec();
        seen.sort_unstable();
        seen.dedup();
        assert_eq!(seen.len(), named.len(), "two permissions share a bit");
        for bit in named {
            assert_eq!(decode(bit).len(), 1, "{bit:#x} decoded to more than one");
        }
    }

    #[test]
    fn nothing_requested_decodes_to_nothing() {
        assert!(decode(0).is_empty());
    }

    #[test]
    fn answering_is_off_until_the_host_asks_for_it() {
        let p = Permissions::default();
        assert!(
            !p.is_enabled(),
            "an unwired host must not leave pages waiting on a prompt"
        );
        p.set_enabled(true);
        assert!(p.is_enabled());
    }

    #[test]
    fn ids_are_unique_and_never_zero() {
        let p = Permissions::default();
        let ids: Vec<_> = (0..4).map(|_| p.next_id()).collect();
        assert!(!ids.contains(&0));
        let mut sorted = ids.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted.len(), ids.len(), "ids repeated: {ids:?}");
        assert_eq!(p.outstanding(), 0);
    }
}
