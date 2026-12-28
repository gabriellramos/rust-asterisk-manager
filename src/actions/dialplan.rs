//! Actions to see, reload and change the dialplan.

use crate::ActionRequest;

action! {
    /// Loads the dialplan again, like `dialplan reload` in the command line of the
    /// server. The calls in progress go on. What [`DialplanExtensionAdd`] added is lost.
    ///
    /// AMI has no action with this name, so this sends `Reload` for `pbx_config`, the
    /// module of the dialplan. A line with an error is only skipped, and told in the log
    /// of the server: check the result with [`ShowDialPlan`].
    DialplanReload = "Reload"
}

impl DialplanReload {
    /// Loads `extensions.conf` again.
    pub fn new() -> Self {
        Self::action().with("Module", "pbx_config")
    }
}

impl Default for DialplanReload {
    fn default() -> Self {
        Self::new()
    }
}

action! {
    /// Loads the configuration of a module again.
    Reload
}

impl Reload {
    /// Such as `app_queue`, `res_pjsip` or `pbx_config`.
    pub fn module(module: impl Into<String>) -> Self {
        Self::action().with_required("Module", module)
    }

    /// Every module. It can take long in a busy server.
    pub fn every_module() -> Self {
        Self::action()
    }
}

action! {
    /// Lists the dialplan. Send it with [`Manager::list`](crate::Manager::list): the
    /// answer has [`ListDialplan`](crate::events::Event::ListDialplan). A context or an
    /// extension that does not exist is refused.
    ShowDialPlan
}

impl ShowDialPlan {
    /// The whole dialplan, which can be large.
    pub fn new() -> Self {
        Self::action()
    }

    /// Only this context.
    pub fn context(self, context: impl Into<String>) -> Self {
        self.with_required("Context", context)
    }

    /// Only what matches this extension, also in patterns and in included contexts.
    pub fn extension(self, extension: impl Into<String>) -> Self {
        self.with_required("Extension", extension)
    }
}

impl Default for ShowDialPlan {
    fn default() -> Self {
        Self::new()
    }
}

action! {
    /// Adds a step to an extension, until the dialplan is loaded again. It is not
    /// written in `extensions.conf`.
    ///
    /// What it adds can run any application of the server, so do not make it from what
    /// a user typed.
    DialplanExtensionAdd
}

impl DialplanExtensionAdd {
    /// Creates the context if it does not exist. The first step has the priority 1, and
    /// 0 is refused. An extension such as `100/200` is only for the caller 200.
    ///
    /// The server refuses a step that exists, unless you use [`replace`](Self::replace).
    pub fn new(
        context: impl Into<String>,
        extension: impl Into<String>,
        priority: u32,
        application: impl Into<String>,
        data: impl Into<String>,
    ) -> Self {
        let mut add = Self::action()
            .with_required("Context", context)
            .with_required("Extension", extension)
            .with("Priority", priority.min(i32::MAX as u32).to_string())
            .with_required("Application", application)
            .with("ApplicationData", data);
        if priority == 0 {
            add.0.refuse("priority is 0".to_string());
        }
        add
    }

    /// Makes the extension have the state of a device, such as `PJSIP/100`.
    pub fn hint(
        context: impl Into<String>,
        extension: impl Into<String>,
        device: impl Into<String>,
    ) -> Self {
        Self::action()
            .with_required("Context", context)
            .with_required("Extension", extension)
            .with("Priority", "hint")
            .with_required("Application", device)
    }

    /// Replaces the step if it exists, instead of being refused.
    pub fn replace(self) -> Self {
        self.with("Replace", "yes")
    }
}

action! {
    /// Removes an extension, until the dialplan is loaded again. It is not removed from
    /// `extensions.conf`.
    DialplanExtensionRemove
}

impl DialplanExtensionRemove {
    /// Every step of the extension.
    pub fn new(context: impl Into<String>, extension: impl Into<String>) -> Self {
        Self::action()
            .with_required("Context", context)
            .with_required("Extension", extension)
    }

    /// Only the step with this priority, from 1, or `hint`.
    pub fn priority(self, priority: impl Into<String>) -> Self {
        self.with_required("Priority", priority)
    }
}

action! {
    /// Asks for the state of an extension that has a hint. The response has it in the
    /// `Status` and `StatusText` fields, with the values of
    /// [`ExtensionStatus`](crate::events::ExtensionStatus).
    ExtensionState
}

impl ExtensionState {
    /// The state is -1 if the extension has no hint.
    pub fn new(context: impl Into<String>, extension: impl Into<String>) -> Self {
        Self::action()
            .with_required("Context", context)
            .with_required("Exten", extension)
    }
}

action! {
    /// Asks for the state of every extension that has a hint. Send it with
    /// [`Manager::list`](crate::Manager::list): the answer has
    /// [`ExtensionStatus`](crate::events::Event::ExtensionStatus).
    ExtensionStateList
}

impl ExtensionStateList {
    /// Every extension.
    pub fn new() -> Self {
        Self::action()
    }
}

impl Default for ExtensionStateList {
    fn default() -> Self {
        Self::new()
    }
}

into_request!(
    DialplanReload,
    Reload,
    ShowDialPlan,
    DialplanExtensionAdd,
    DialplanExtensionRemove,
    ExtensionState,
    ExtensionStateList
);
