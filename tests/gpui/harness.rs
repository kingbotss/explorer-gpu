#![allow(dead_code)]
use gpui::actions;
actions!(
    explorer,
    [
        Quit,
        NewTab,
        NewFolderTab,
        NewTerminalTab,
        NewWindow,
        NewFolderWindow,
        NewTerminalWindow,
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
mod screenshot_window {
    include!("../../src/screenshot_window.rs");
    #[cfg(test)]
    mod regression {
        include!("screenshots.rs");
    }
}
#[path = "../../src/storage_window.rs"]
mod storage_window;
#[path = "../../src/tools_window.rs"]
mod tools_window;
mod terminal_window {
    include!("../../src/terminal_window.rs");
    #[cfg(test)]
    mod regression {
        include!("terminal.rs");
    }
}
mod app {
    include!("../../src/app.rs");
    #[cfg(test)]
    mod regression {
        include!("dispatch.rs");
    }
}
mod archive_window {
    include!("../../src/archive_window.rs");
    #[cfg(test)]
    mod regression {
        include!("archive.rs");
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
