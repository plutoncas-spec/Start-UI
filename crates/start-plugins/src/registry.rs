use start_core::{Action, AppState, Catalog, Effect, ResolvedPaths, Route};
use start_gfx::{Framebuffer, Rect, TextRenderer};

/// Read-only context handed to a module on every draw.
pub struct ModuleCtx<'a> {
    pub state: &'a AppState,
    pub catalog: &'a Catalog,
    pub paths: &'a ResolvedPaths,
    pub backend: &'a str,
    pub launch_mode: &'a str,
    pub font: &'a str,
    /// Screen to return to when the settings module is dismissed.
    pub back_route: Route,
}

/// A screen module. `draw` must not allocate.
pub trait Module {
    fn id(&self) -> &'static str;
    fn title(&self) -> &'static str;
    fn handle(&mut self, action: Action, ctx: &ModuleCtx<'_>) -> Effect;
    /// Called when the screen becomes active, so editors can seed their fields.
    fn enter(&mut self, _ctx: &ModuleCtx<'_>) {}
    fn draw(&self, ctx: &ModuleCtx<'_>, fb: &mut Framebuffer, text: &TextRenderer, area: Rect);
}

#[derive(Default)]
pub struct Registry {
    modules: Vec<Box<dyn Module>>,
}

impl Registry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(&mut self, module: Box<dyn Module>) {
        self.modules.push(module);
    }

    pub fn get(&self, id: &str) -> Option<&dyn Module> {
        self.modules
            .iter()
            .find(|module| module.id() == id)
            .map(|module| module.as_ref())
    }

    pub fn get_mut(&mut self, id: &str) -> Option<&mut (dyn Module + 'static)> {
        self.modules
            .iter_mut()
            .find(|module| module.id() == id)
            .map(|module| module.as_mut())
    }

    pub fn len(&self) -> usize {
        self.modules.len()
    }

    pub fn is_empty(&self) -> bool {
        self.modules.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_finds_settings() {
        let mut registry = Registry::new();
        registry.register(Box::new(crate::settings::SettingsModule::new()));
        assert!(registry.get("settings").is_some());
        assert!(registry.get("missing").is_none());
    }
}
