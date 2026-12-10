//! Starting points for a new scene.

use glam::Vec2;
use walrus_core::Color;
use walrus_scene::SceneDocument;
use walrus_widgets::designs::{Design, Spec, insert};

#[derive(Clone, Debug)]
pub struct Template {
    pub name: &'static str,
    pub description: &'static str,
    design: Option<Design>,
}

/// The templates on offer.
pub fn catalogue() -> Vec<Template> {
    vec![
        Template { name: "Blank", description: "An empty dark canvas.", design: None },
        Template {
            name: "Digital clock",
            description: "Large digits with the date.",
            design: Some(Design::Digital { seconds: false, date: true }),
        },
        Template {
            name: "Analog clock",
            description: "A dial with a smooth second hand.",
            design: Some(Design::Analog { smooth: true, numerals: false }),
        },
        Template { name: "Ring clock", description: "Time as rings that fill up.", design: Some(Design::Rings { smooth: false }) },
        Template { name: "System monitor", description: "Processor, memory and network load.", design: Some(Design::System) },
    ]
}

impl Template {
    /// A new 1920 x 1080 scene made from the template.
    pub fn build(&self) -> SceneDocument {
        let mut doc = SceneDocument::new(1920, 1080);
        doc.name = self.name.to_owned();
        doc.canvas.background = Color::parse_hex("#101319").expect("a valid colour");
        if let Some(design) = &self.design {
            insert(&Spec::new(design.clone()), &doc, Vec2::new(960.0, 540.0)).apply(&mut doc).expect("a design always fits an empty scene");
        }
        doc
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_template_is_a_valid_scene_and_only_the_blank_one_is_empty() {
        for t in catalogue() {
            let doc = t.build();
            doc.validate().unwrap_or_else(|e| panic!("{}: {e}", t.name));
            assert_eq!(doc.nodes.is_empty(), t.name == "Blank", "{}", t.name);
            // Round-trips through the file format.
            assert_eq!(SceneDocument::from_json(&doc.to_json()).unwrap().to_json(), doc.to_json());
        }
    }
}
