#![allow(dead_code)]
use gpui::actions;
actions!(
    explorer,
    [
        Quit,
        NewTab,
        NewFolder,
        CopyFiles,
        PasteFiles,
        UndoFiles,
        ShowHelp,
        RefreshFiles
    ]
);
#[path = "../../src/editor_quit.rs"]
mod editor_quit;
mod editor_window {
    include!("../../src/editor_window.rs");
    #[cfg(test)]
    mod regression {
        include!("editor.rs");
    }
}
#[path = "../../src/icons.rs"]
mod icons;
#[path = "../../src/input.rs"]
mod input;
#[path = "../../src/jobs.rs"]
mod jobs;
#[path = "../../src/json_tools.rs"]
mod json_tools;
#[path = "../../src/native.rs"]
mod native;
#[path = "../../src/recovery_window.rs"]
mod recovery_window;
#[path = "../../src/tools_window.rs"]
mod tools_window;
mod app {
    include!("../../src/app.rs");
    #[cfg(test)]
    mod regression {
        include!("dispatch.rs");
    }
}
mod duplicates_window {
    include!("../../src/duplicates_window.rs");
    #[cfg(test)]
    mod regression {
        include!("duplicates.rs");
    }
}
#[cfg(test)]
mod quit_regression {
    include!("quit.rs");
}
