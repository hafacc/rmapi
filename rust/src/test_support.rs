//! helpers more than one test module uses

#[cfg(feature = "page")]
use crate::files::page::blocks::{CrdtId, PackedPoint, Points, Stroke};
#[cfg(feature = "page")]
use crate::files::page::{Color, Pen};
#[cfg(feature = "client")]
use serde_json::{Value, json};

/// compile only if `T` is `Send`
#[cfg(feature = "client")]
pub(crate) const fn assert_send<T: Send>(_: &T) {}

/// an empty directory of this process for the test `name`
#[cfg(feature = "native")]
pub(crate) fn scratch(name: &str) -> std::path::PathBuf {
    let path = std::env::temp_dir().join(format!("rmapi-rs-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&path);
    std::fs::create_dir_all(&path).expect("a scratch directory");
    path
}

/// a one-point stroke starting at `x`, as a tablet's fineliner draws it
#[cfg(feature = "page")]
pub(crate) fn stroke(x: f32) -> Stroke {
    Stroke {
        pen: Pen::from_code(17),
        color: Color::from_code(0),
        thickness_scale: 2.0,
        starting_length: 0.0,
        points: Points::Packed(vec![PackedPoint {
            x,
            y: 1.0,
            speed: 40,
            width: 16,
            direction: 128,
            pressure: 204,
        }]),
        timestamp_id: Some(CrdtId::new(0, 1)),
        move_id: None,
        color_rgba: None,
    }
}

/// a `.content` register: a value and the stamp of its last write
#[cfg(feature = "client")]
pub(crate) fn register(stamp: &str, value: &Value) -> Value {
    json!({"timestamp": stamp, "value": value})
}

#[cfg(feature = "library")]
mod accounts;

#[cfg(feature = "library")]
pub(crate) use accounts::{FaultyStore, SlowStore, block_on, insert_notebook, notebook};
