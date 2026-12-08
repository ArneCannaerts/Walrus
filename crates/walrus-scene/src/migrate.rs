//! Upgrades older scene documents to the current format.
//!
//! Each step is a pure function on the JSON value that turns version `n` into
//! version `n + 1`. Steps never read files and are tested one by one, so a
//! scene saved by any earlier release keeps loading.

use crate::SceneError;
use crate::document::FORMAT_VERSION;
use serde_json::Value;

/// One upgrade step: turns a version `n` document into version `n + 1`.
pub type Step = fn(&mut Value) -> Result<(), String>;

/// `STEPS[i]` upgrades version `i + 1` to `i + 2`. Version 1 is the first
/// format, so there is nothing to upgrade yet.
const STEPS: &[Step] = &[];

const _: () = assert!(STEPS.len() as u32 + 1 == FORMAT_VERSION, "one step per format version");

/// Brings `doc` up to [`FORMAT_VERSION`].
pub fn upgrade(doc: &mut Value) -> Result<(), SceneError> {
    upgrade_with(doc, STEPS, FORMAT_VERSION)
}

fn upgrade_with(doc: &mut Value, steps: &[Step], current: u32) -> Result<(), SceneError> {
    let found = version_of(doc)?;
    if found > current {
        return Err(SceneError::TooNew { found, supported: current });
    }
    for version in found..current {
        let step = steps[(version - 1) as usize];
        step(doc).map_err(|why| SceneError::Migration { from: version, why })?;
        doc["format_version"] = Value::from(version + 1);
    }
    Ok(())
}

fn version_of(doc: &Value) -> Result<u32, SceneError> {
    let v = doc.get("format_version").ok_or_else(|| SceneError::Invalid("missing format_version".into()))?;
    v.as_u64()
        .and_then(|v| u32::try_from(v).ok())
        .filter(|v| *v >= 1)
        .ok_or_else(|| SceneError::Invalid(format!("format_version must be a whole number from 1, got {v}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    // A made-up history: v1 called the canvas "size", v2 renamed it.
    fn v1_to_v2(doc: &mut Value) -> Result<(), String> {
        let obj = doc.as_object_mut().ok_or("not an object")?;
        let size = obj.remove("size").ok_or("missing size")?;
        obj.insert("canvas".into(), size);
        Ok(())
    }
    fn v2_to_v3(doc: &mut Value) -> Result<(), String> {
        doc["canvas"]["background"] = json!("#000000");
        Ok(())
    }
    const FAKE: &[Step] = &[v1_to_v2, v2_to_v3];

    #[test]
    fn steps_run_in_order_and_bump_the_version() {
        let mut doc = json!({"format_version": 1, "size": {"width": 10, "height": 20}});
        upgrade_with(&mut doc, FAKE, 3).unwrap();
        assert_eq!(doc, json!({"format_version": 3, "canvas": {"width": 10, "height": 20, "background": "#000000"}}));

        let mut doc = json!({"format_version": 2, "canvas": {"width": 1, "height": 1}});
        upgrade_with(&mut doc, FAKE, 3).unwrap();
        assert_eq!(doc["canvas"]["background"], "#000000");
    }

    #[test]
    fn failures_and_versions_are_reported() {
        let mut doc = json!({"format_version": 1});
        assert!(matches!(upgrade_with(&mut doc, FAKE, 3), Err(SceneError::Migration { from: 1, .. })));
        let mut doc = json!({"format_version": 4});
        assert!(matches!(upgrade_with(&mut doc, FAKE, 3), Err(SceneError::TooNew { found: 4, supported: 3 })));
        for bad in [json!({}), json!({"format_version": 0}), json!({"format_version": "1"})] {
            let mut doc = bad;
            assert!(matches!(upgrade(&mut doc), Err(SceneError::Invalid(_))));
        }
    }

    #[test]
    fn current_version_is_unchanged() {
        let mut doc = json!({"format_version": FORMAT_VERSION, "x": 1});
        let before = doc.clone();
        upgrade(&mut doc).unwrap();
        assert_eq!(doc, before);
    }
}
