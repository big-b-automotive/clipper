//! The microphones (active capture devices) a person can choose between.

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mic {
    /// Windows' endpoint id; stays the same across restarts, so it can be saved.
    pub id: String,
    pub name: String,
    pub default: bool,
}

/// Empty if the devices cannot be listed; a missing list must never stop settings opening.
pub fn list() -> Vec<Mic> {
    // Each thread that talks to COM needs this once; a repeat or a mismatch is harmless here.
    let _ = wasapi::initialize_mta();
    let Ok(e) = wasapi::DeviceEnumerator::new() else {
        return Vec::new();
    };
    let default = e
        .get_default_device(wasapi::Direction::Capture)
        .and_then(|d| d.get_id())
        .ok();
    let Ok(all) = e.get_device_collection(wasapi::Direction::Capture) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for dev in (&all).into_iter().flatten() {
        let (Ok(id), Ok(name)) = (dev.get_id(), dev.get_friendlyname()) else {
            continue;
        };
        out.push(Mic {
            default: default.as_deref() == Some(id.as_str()),
            id,
            name,
        });
    }
    out
}
