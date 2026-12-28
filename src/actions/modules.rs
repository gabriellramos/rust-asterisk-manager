//! Actions for the modules of the server.

use super::is_empty;
use crate::{ActionRequest, AmiResponse};

action! {
    /// Loads or unloads a module. The server says in the response if it could not. The user
    /// needs the `system` class in the `write` option of `manager.conf`.
    ///
    /// To load the configuration of a module again, use [`Reload`](super::Reload).
    ModuleLoad
}

impl ModuleLoad {
    /// Loads a module of the folder of the server, such as `app_queue`.
    pub fn load(module: impl Into<String>) -> Self {
        Self::new(module, "load")
    }

    /// Unloads a module. The server refuses it while something uses the module.
    pub fn unload(module: impl Into<String>) -> Self {
        Self::new(module, "unload")
    }

    /// Unloads a module and loads it again, such as after an update of its file. If it
    /// cannot be loaded again, it stays unloaded.
    pub fn refresh(module: impl Into<String>) -> Self {
        Self::new(module, "refresh")
    }

    fn new(module: impl Into<String>, load_type: &str) -> Self {
        let mut module = module.into();
        // The server looks for a file here, unlike in the other actions.
        if !is_empty(&module) && !module.ends_with(".so") {
            module.push_str(".so");
        }
        Self::action()
            .with_required("Module", module)
            .with("LoadType", load_type)
    }
}

action! {
    /// Checks whether a module is loaded. If it is not, the server refuses the action, so
    /// [`send`](crate::Manager::send) returns
    /// [`SendError::Refused`](crate::SendError::Refused). The user needs the `system` class
    /// in the `write` option of `manager.conf`.
    ///
    /// A module that is loaded may not run, if it could not start. See
    /// [`Module::is_running`].
    ModuleCheck
}

impl ModuleCheck {
    /// Such as `app_queue`.
    pub fn new(module: impl Into<String>) -> Self {
        Self::action().with_required("Module", module)
    }
}

action! {
    /// Lists the modules that are loaded.
    ///
    /// AMI has no action for this, so it sends the command `module show`. The user needs
    /// the `command` class in the `write` option of `manager.conf`.
    ///
    /// ```rust,no_run
    /// # async fn example(manager: asterisk_manager::Manager) -> Result<(), asterisk_manager::SendError> {
    /// use asterisk_manager::actions::ModuleShow;
    ///
    /// let response = manager.send(ModuleShow::like("pjsip")).await?;
    /// for module in ModuleShow::modules(&response) {
    ///     println!("{}: {}", module.name, module.description);
    /// }
    /// # Ok(())
    /// # }
    /// ```
    ModuleShow = "Command"
}

impl ModuleShow {
    /// Every module.
    pub fn new() -> Self {
        Self::action().with("Command", "module show")
    }

    /// Only the ones with this text in their name, in any case. It can only have letters,
    /// digits, `_`, `-` and `.`.
    pub fn like(text: impl AsRef<str>) -> Self {
        let text = text.as_ref();
        let mut show = Self::action().with("Command", format!("module show like {text}"));
        let is_valid = |c: char| c.is_ascii_alphanumeric() || "_-.".contains(c);
        if text.is_empty() || !text.chars().all(is_valid) {
            show.0
                .refuse(format!("'{text}' is not part of the name of a module"));
        }
        show
    }

    /// The modules in the response.
    pub fn modules(response: &AmiResponse) -> Vec<Module> {
        let lines = response.command_output.iter().flatten();
        lines.filter_map(|line| Module::parse(line)).collect()
    }
}

impl Default for ModuleShow {
    fn default() -> Self {
        Self::new()
    }
}

into_request!(ModuleLoad, ModuleCheck, ModuleShow);

/// A module that is loaded. See [`ModuleShow`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Module {
    /// Such as `app_queue.so`. The parts of the server itself do not have the `.so`.
    pub name: String,
    /// The server cuts it after 40 bytes.
    pub description: String,
    /// How many things use it now. It cannot be unloaded while they do.
    pub use_count: u32,
    /// Whether it runs. If not, it was loaded, but could not start.
    pub is_running: bool,
    /// `core`, `extended`, `deprecated` or `unknown`.
    pub support_level: String,
}

impl Module {
    /// Reads a line of the table, or `None` for the first and the last ones. From the end,
    /// because the name can be longer than its column, and the description has spaces.
    fn parse(line: &str) -> Option<Self> {
        let (name, rest) = line.split_once(' ')?;
        let (rest, support_level) = rest.trim_end().rsplit_once(' ')?;
        let rest = rest.trim_end();
        let (rest, is_running) = match rest.strip_suffix("Not Running") {
            Some(rest) => (rest, false),
            None => (rest.strip_suffix("Running")?, true),
        };
        let (description, use_count) = rest.trim_end().rsplit_once(' ')?;
        Some(Self {
            name: name.to_string(),
            description: description.trim().to_string(),
            use_count: use_count.parse().ok()?,
            is_running,
            support_level: support_level.to_string(),
        })
    }
}
