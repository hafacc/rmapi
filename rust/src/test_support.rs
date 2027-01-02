//! helpers more than one test module uses

#[cfg(feature = "page")]
use crate::files::page::blocks::{CrdtId, PackedPoint, Points, Stroke};
#[cfg(feature = "page")]
use crate::files::page::{Color, Pen};
#[cfg(feature = "client")]
use serde_json::{Value, json};
#[cfg(feature = "page")]
use std::path::Path;
#[cfg(any(feature = "native", feature = "page"))]
use std::path::PathBuf;

/// compile only if `T` is `Send`
#[cfg(feature = "client")]
pub(crate) const fn assert_send<T: Send>(_: &T) {}

/// an empty directory of this process for the test `name`
#[cfg(feature = "native")]
pub(crate) fn scratch(name: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!("rmapi-rs-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&path);
    std::fs::create_dir_all(&path).expect("a scratch directory");
    path
}

/// the directory of the fixtures this crate and its bindings share
#[cfg(feature = "page")]
pub(crate) fn testdata() -> PathBuf {
    Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../testdata")).to_path_buf()
}

/// the fixture `name` in `testdata/next/`, or in `testdata/` when it has no newer one there
#[cfg(feature = "page")]
pub(crate) fn fixture(name: &str) -> PathBuf {
    let next = testdata().join("next").join(name);
    if next.exists() {
        next
    } else {
        testdata().join(name)
    }
}

/// every `.rm` fixture, in order of its name
#[cfg(feature = "page")]
pub(crate) fn fixture_pages() -> Vec<PathBuf> {
    let names: std::collections::BTreeSet<String> = ["rm", "next/rm"]
        .into_iter()
        .filter_map(|directory| std::fs::read_dir(testdata().join(directory)).ok())
        .flatten()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .filter(|name| Path::new(name).extension().is_some_and(|it| it == "rm"))
        .collect();
    names
        .iter()
        .map(|name| fixture(&format!("rm/{name}")))
        .collect()
}

/// write the fixture `name` to `testdata/next/`, or remove it there when the one the bindings
/// read holds `bytes` already
#[cfg(feature = "page")]
pub(crate) fn write_fixture(name: &str, bytes: &[u8]) {
    let next = testdata().join("next").join(name);
    if std::fs::read(testdata().join(name)).is_ok_and(|held| held == bytes) {
        let _ = std::fs::remove_file(next);
    } else {
        std::fs::create_dir_all(next.parent().unwrap()).unwrap();
        std::fs::write(next, bytes).unwrap();
    }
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
