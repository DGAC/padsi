///
/// Handler which allows desktop screensaver inhibition and locking
/// using the org.freedesktop.ScreenSaver and org.gnome.ScreenSaver services
///
use super::service_match::ServiceMatchHandlerFactory;
use super::HandlerFactory;
pub struct ScreensaverHandlerFactory {
    inner: ServiceMatchHandlerFactory
}

impl ScreensaverHandlerFactory {
    pub fn new() -> Self {
        let inner=ServiceMatchHandlerFactory::new(
            vec!["org.freedesktop.ScreenSaver", "org.gnome.ScreenSaver"]
        );
        Self{inner}
    }
}

impl HandlerFactory for ScreensaverHandlerFactory {
    fn create(&self) -> Box<dyn super::Handler + Send + Sync> {
        self.inner.create()
    }
}
