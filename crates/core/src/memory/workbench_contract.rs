use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct WorkbenchSurface {
    pub surface_id: String,
    pub report_api: String,
    pub private_raw_allowed: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct WorkbenchApiMap {
    pub surfaces: Vec<WorkbenchSurface>,
    pub missing_report_apis: Vec<String>,
}
