//! Optional additive Desktop v1 capabilities; never part of auth_ok or start.
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

pub(crate) const VERSION: u32 = 1;

/// FEC V2 (`0x18` GF(2^8) dual-redundancy parity) mode name in
/// [`Capabilities::fec_modes`].
pub(crate) const FEC_MODE_RS_V2: &str = "rsV2";
/// Single XOR parity (`0x15`) mode name; always implied by `datagrams`.
pub(crate) const FEC_MODE_XOR_V1: &str = "xorV1";

#[derive(Default, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct Capabilities {
    pub cursor_modes: Vec<String>,
    pub system_keys: Vec<String>,
    pub audio_codecs: Vec<String>,
    pub virtual_display_modes: Vec<String>,
    pub host_state: bool,
    pub dictation: bool,
    pub unlock: bool,
    pub wake_on_lan: bool,
    pub clipboard_image: bool,
    pub disconnect_lock: bool,
    pub path_stats: bool,
    pub visibility_pause: bool,
    /// FEC redundancy modes the client can decode for desktop video datagrams
    /// (`"xorV1"` / `"rsV2"`). Only honoured when `datagrams` is negotiated;
    /// older clients that omit it intersect to an empty list and keep the
    /// implicit single-XOR behaviour.
    pub fec_modes: Vec<String>,
    /// The client accepts desktop video datagrams (chunked `0x10` + FEC) on
    /// the *relayed* path instead of the reliable stream. Off by default so
    /// existing clients keep `relayed_video_uses_the_reliable_stream`.
    pub relay_video_datagram: bool,
    /// V2 pointer, modifier and pixel-scroll input messages. This is offered
    /// only by a macOS host with active screen control consent.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub input_v2: bool,
}

impl Capabilities {
    pub fn intersection(self, offered: Self, datagrams: bool) -> Self {
        fn intersect(requested: Vec<String>, offered: Vec<String>) -> Vec<String> {
            offered
                .into_iter()
                .filter(|name| requested.contains(name))
                .collect()
        }
        let mut cursor_modes = intersect(self.cursor_modes, offered.cursor_modes);
        if !datagrams {
            cursor_modes.retain(|mode| mode != "separateV1");
        }
        Self {
            cursor_modes,
            system_keys: intersect(self.system_keys, offered.system_keys),
            audio_codecs: if datagrams {
                intersect(self.audio_codecs, offered.audio_codecs)
            } else {
                Vec::new()
            },
            virtual_display_modes: intersect(
                self.virtual_display_modes,
                offered.virtual_display_modes,
            ),
            host_state: self.host_state && offered.host_state,
            dictation: self.dictation && offered.dictation,
            unlock: false,
            wake_on_lan: self.wake_on_lan && offered.wake_on_lan,
            clipboard_image: self.clipboard_image && offered.clipboard_image,
            disconnect_lock: self.disconnect_lock && offered.disconnect_lock,
            path_stats: self.path_stats && offered.path_stats,
            visibility_pause: self.visibility_pause && offered.visibility_pause,
            // FEC/relay-datagram modes ride on unreliable datagrams; without
            // them neither can be used, so the intersection stays empty.
            fec_modes: if datagrams {
                intersect(self.fec_modes, offered.fec_modes)
            } else {
                Vec::new()
            },
            relay_video_datagram: datagrams && self.relay_video_datagram && offered.relay_video_datagram,
            input_v2: self.input_v2 && offered.input_v2,
        }
    }

    pub fn reliable_cursor(&self) -> bool {
        self.cursor_modes
            .iter()
            .any(|mode| mode == "positionReliableV1")
    }

    /// True when the 0x17 cursor datagram was negotiated (datagram carrier only).
    pub fn separate_cursor(&self) -> bool {
        self.cursor_modes.iter().any(|mode| mode == "separateV1")
    }

    /// True when Opus audio datagrams were negotiated (datagram carrier only).
    pub fn audio_opus(&self) -> bool {
        self.audio_codecs.iter().any(|codec| codec == "opus")
    }

    /// True when the GF(2^8) dual-redundancy FEC V2 (`0x18`) was negotiated,
    /// so the host sends two parity packets per stripe and the receiver can
    /// recover any two lost chunks with 0 RTT.
    pub fn fec_rs_v2(&self) -> bool {
        self.fec_modes.iter().any(|mode| mode == FEC_MODE_RS_V2)
    }

    /// True when desktop video may use chunked FEC datagrams on the relay path
    /// (requires `relayVideoDatagram` from both ends; see
    /// [`Self::intersection`]).
    pub fn relay_video_datagram(&self) -> bool {
        self.relay_video_datagram
    }
}

pub(crate) fn action_result(
    request_id: &str,
    action: &'static str,
    result: Result<Option<&'static str>, &'static str>,
) -> Value {
    let mut value = json!({"type":"desktop_action_result","requestId":request_id,"action":action,"ok":result.is_ok()});
    if let Ok(Some(code)) | Err(code) = result {
        value["code"] = json!(code);
    }
    value
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn caps_intersect_known_values_and_datagrams_require_trusted_carrier() {
        let request = || {
            serde_json::from_str::<Capabilities>(
                r#"{
            "cursorModes":["separateV1","unknown","positionReliableV1","separateV1"],
            "audioCodecs":["opus"],"unlock":true,"pathStats":true,"future":42,
            "fecModes":["xorV1","rsV2"],"relayVideoDatagram":true
        }"#,
            )
            .unwrap()
        };
        let mut offered = request();
        offered.cursor_modes = vec!["positionReliableV1".into(), "separateV1".into()];
        let ws = request().intersection(offered, false);
        assert_eq!(ws.cursor_modes, ["positionReliableV1"]);
        assert!(ws.audio_codecs.is_empty());
        assert!(!ws.unlock && ws.path_stats && !ws.host_state);
        // Without datagrams neither FEC modes nor relay video datagrams survive.
        assert!(ws.fec_modes.is_empty(), "fec modes need a datagram carrier");
        assert!(!ws.relay_video_datagram, "relay video datagram needs a datagram carrier");
        let mut offered_again = request();
        offered_again.cursor_modes = vec!["positionReliableV1".into(), "separateV1".into()];
        let dg = request().intersection(offered_again, true);
        assert_eq!(dg.fec_modes, ["xorV1", "rsV2"]);
        assert!(dg.fec_rs_v2());
        assert!(dg.relay_video_datagram());
        assert_eq!(
            action_result("r", "copy_image_to_clipboard", Ok(Some("clipboardOnly"))),
            json!({"type":"desktop_action_result","requestId":"r","action":"copy_image_to_clipboard","ok":true,"code":"clipboardOnly"})
        );
    }

    /// Older clients omit `fecModes`/`relayVideoDatagram`: the intersection
    /// must be empty/off so they keep the implicit single-XOR + reliable-relay
    /// behaviour byte-for-byte.
    #[test]
    fn older_clients_without_fec_or_relay_fields_intersect_to_legacy_defaults() {
        let mut offered: Capabilities = serde_json::from_str(
            r#"{"cursorModes":["positionReliableV1"],"audioCodecs":["opus"]}"#,
        )
        .unwrap();
        offered.fec_modes = vec!["xorV1".into(), "rsV2".into()];
        offered.relay_video_datagram = true;
        let legacy: Capabilities = serde_json::from_str(r#"{"cursorModes":["positionReliableV1"]}"#).unwrap();
        let caps = legacy.intersection(offered, true);
        assert!(caps.fec_modes.is_empty(), "legacy client never negotiates rsV2");
        assert!(!caps.fec_rs_v2());
        assert!(!caps.relay_video_datagram(), "legacy client stays on the reliable relay stream");
        assert_eq!(caps.cursor_modes, ["positionReliableV1"]);
    }
}
