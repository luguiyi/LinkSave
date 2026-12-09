//! Release-freeze checks: the numeric protocol/layout contracts, builtin
//! profiles, and the profile -> `layout.json` projection must stay stable.

use linksave::profile::{install, Profile};
use linksave::unit::{Kind, Layout, LAYOUT_VERSION};

#[test]
fn wire_and_cloud_version_numbers_are_frozen() {
    assert_eq!(linksave::output::SCHEMA, "linksave/v1");
    assert_eq!(linksave::output::PROTOCOL, 1);
    assert_eq!(LAYOUT_VERSION, 2);
    assert_eq!(linksave::meta::SCHEMA, 2);
    assert!(linksave::output::FEATURES.contains(&"http-backend"));
}

#[test]
fn builtin_profiles_keep_their_neutral_and_link_slot_shapes() {
    let generic = linksave::profile::builtin("generic").unwrap();
    assert_eq!(generic.roots.states, "states");
    assert_eq!(generic.roots.saves, "saves");
    assert_eq!(generic.roots.games, "roms");
    assert_eq!(generic.units["state"].scope, "none");
    assert_eq!(generic.units["state"].layout.as_deref(), Some("plain"));

    let linkslot = linksave::profile::builtin("linkslot").unwrap();
    assert_eq!(linkslot.roots.states, "States");
    assert_eq!(linkslot.units["state"].scope, "core");
    assert_eq!(linkslot.units["state"].layout.as_deref(), Some("ring"));
}

#[test]
fn layout_units_are_taken_from_the_active_profile() {
    let text = r#"{
  "schema": "linksave/profile/1",
  "id": "conformance",
  "platforms": [{"dir": "XYZ", "rom_ext": ["xyz"], "cores": []}],
  "roots": {"games": "roms", "states": "states", "saves": "saves"},
  "units": {
    "state": {"scope": "none", "local": "{states}/{platform}/{game}.state",
              "cloud": "{platform}/{sha}/state", "layout": "plain"},
    "sav": {"scope": "none", "local": "{saves}/{platform}/{game}.sav",
            "cloud": "{platform}/{sha}/sav"},
    "notes": {"scope": "none", "local": "{states}/{platform}/{game}.notes/",
              "cloud": "{platform}/{sha}/notes", "layout": "ring",
              "files": {"match": ["*.txt"]}}
  }
}"#;
    let profile = Profile::parse(text).unwrap();
    install(linksave::profile::LoadedProfile {
        profile,
        source: "conformance".to_string(),
    });
    let layout = Layout::current();
    let mut units = layout.units.clone();
    units.sort();
    assert_eq!(units, ["notes", "sav", "state"]);
    assert_eq!(layout.app, linksave::layout::app());
    layout.validate().unwrap();
    assert!(Kind::all().iter().any(|kind| kind.as_str() == "notes"));
    linksave::profile::clear();
}
