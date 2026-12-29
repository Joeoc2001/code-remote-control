use std::sync::Arc;

use crate::agents::ContainerHost;
use crate::tasks::Deps;
use crate::tasks::config_templates::ConfigTemplateStore;

pub struct App {
    pub deps: Deps,
    pub templates: ConfigTemplateStore,
    pub host: Arc<dyn ContainerHost>,
    pub build_id: String,
}
