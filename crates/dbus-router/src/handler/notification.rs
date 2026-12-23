///
/// Handler which allows desktop notifications through
/// the org.freedesktop.Notifications service
///

use super::service_match::ServiceMatchHandlerFactory;
use super::HandlerFactory;
pub struct NotificationHandlerFactory {
    inner: ServiceMatchHandlerFactory
}

impl NotificationHandlerFactory {
    pub fn new() -> Self {
        let inner=ServiceMatchHandlerFactory::new(
            vec!["org.freedesktop.Notifications"]
        );
        Self{inner}
    }
}

impl HandlerFactory for NotificationHandlerFactory {
    fn create(&self) -> Box<dyn super::Handler + Send + Sync> {
        self.inner.create()
    }
}
