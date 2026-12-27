use std::path::Path;
use std::time::Duration;

use super::chrome::Failure;
use super::keyboard;

#[derive(Clone, Debug)]
pub(super) enum Action {
    Click,
    DoubleClick,
    RightClick,
    MiddleClick,
    ClickAt(u32, u32),
    Press,
    Radio(String),
    Fill(String),
    TypeSlowly(String, Duration),
    Append(String),
    Select(Vec<String>),
    Check(Option<String>),
    Uncheck(Option<String>),
    Attach(Vec<String>),
    Hover,
    Drag(String),
    Keys(Vec<String>),
}

impl Action {
    pub(super) fn validate(&self) -> Result<(), Failure> {
        match self {
            Self::Attach(paths) => match paths.iter().find(|path| !Path::new(path).is_file()) {
                Some(path) => Err(format!("the file `{path}` doesn't exist")),
                None => Ok(()),
            },
            Self::Keys(keys) => keys.iter().try_for_each(|key| keyboard::press(key, 0).map(drop)),
            _ => Ok(()),
        }
    }

    pub(super) const fn needs(&self) -> &'static str {
        match self {
            Self::Click
            | Self::DoubleClick
            | Self::RightClick
            | Self::MiddleClick
            | Self::ClickAt(..)
            | Self::Press
            | Self::Radio(_) => "enabled",
            Self::Check(_) | Self::Uncheck(_) => "checkable",
            Self::Select(_) => "selectable",
            Self::Fill(_) | Self::TypeSlowly(..) | Self::Append(_) => "editable",
            Self::Attach(_) => "attached",
            Self::Hover | Self::Drag(_) => "visible",
            Self::Keys(_) => "focused",
        }
    }

    pub(super) const fn target(&self) -> &'static str {
        match self {
            Self::Press => "button",
            Self::Fill(_)
            | Self::TypeSlowly(..)
            | Self::Append(_)
            | Self::Select(_)
            | Self::Attach(_)
            | Self::Keys(_) => "field",
            Self::Check(_) | Self::Uncheck(_) => "checkbox",
            _ => "element",
        }
    }

    pub(super) const fn is_repeatable(&self) -> bool {
        matches!(
            self,
            Self::Radio(_)
                | Self::Fill(_)
                | Self::Select(_)
                | Self::Check(_)
                | Self::Uncheck(_)
                | Self::Attach(_)
                | Self::Hover
        )
    }

    pub(super) const fn may_navigate(&self) -> bool {
        matches!(
            self,
            Self::Click
                | Self::DoubleClick
                | Self::RightClick
                | Self::MiddleClick
                | Self::ClickAt(..)
                | Self::Press
                | Self::Keys(_)
                | Self::Drag(_)
        )
    }
}
