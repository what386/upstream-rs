mod detection;
mod shortcut;

use crate::models::upstream::Package;

pub(super) struct WindowsDesktopHandler;

impl WindowsDesktopHandler {
    pub(super) fn should_auto_integrate(package: &Package) -> bool {
        detection::should_auto_integrate(package)
    }

    pub(super) fn new() -> Self {
        Self
    }
}
