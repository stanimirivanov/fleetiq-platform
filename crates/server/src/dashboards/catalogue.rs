use super::{Base, text};
use serde::{Deserialize, Serialize};

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Catalogue {
    schema_version: u8,
    layout: Base,
    views: Vec<View>,
    instructions: String,
    alerts: bool,
}

#[derive(Deserialize, Serialize)]
#[serde(untagged, deny_unknown_fields)]
enum View {
    Plain {
        r#type: String,
    },
    Gauge {
        r#type: String,
        min: i32,
        warning: i32,
        critical: i32,
        max: i32,
    },
}

impl View {
    fn valid(&self, kind: Option<&str>) -> bool {
        let numeric = matches!(kind, None | Some("integer" | "decimal"));
        match self {
            Self::Plain { r#type } => match r#type.as_str() {
                "value" | "table" | "status" | "timeline" => true,
                "time_series" => numeric,
                _ => false,
            },
            Self::Gauge {
                r#type,
                min,
                warning,
                critical,
                max,
            } => {
                numeric
                    && r#type == "gauge"
                    && min < warning
                    && warning < critical
                    && critical < max
            }
        }
    }
}

impl Catalogue {
    pub(super) fn valid(&self) -> bool {
        self.schema_version == 4
            && (self.instructions.is_empty() || text(&self.instructions))
            && self.layout.valid()
            && match &self.layout {
                Base::Layout(layout) => {
                    layout.schema_version == 2
                        && self.views.len() == layout.panels.len()
                        && self.views.iter().all(|v| v.valid(None))
                }
                Base::Template(template) => {
                    self.views.len() == template.panels.len()
                        && self
                            .views
                            .iter()
                            .zip(&template.panels)
                            .all(|(v, p)| v.valid(Some(&p.kind)))
                }
            }
    }
}
