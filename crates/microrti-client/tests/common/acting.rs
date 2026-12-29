//! Scripted links and federate ambassadors that run a piece of the test at a chosen moment.

use super::*;

use std::sync::mpsc;

pub type Action = Box<dyn FnOnce() + Send>;

/// A scripted link that acts when the ambassador closes it: its connection has ended, and what is left of it
/// is not gone yet.
pub struct ActingLink {
    pub inner: Arc<MockLink>,
    pub when_closed: Mutex<Option<Action>>,
}

impl RtiLink for ActingLink {
    fn call(&self, request: proto::CallRequest) -> Result<proto::CallResponse, LinkError> {
        self.inner.call(request)
    }

    fn next_callback(&self, timeout: Option<Duration>) -> Result<Option<LinkCallback>, LinkError> {
        self.inner.next_callback(timeout)
    }

    fn respond(&self, id: u64, response: proto::CallbackResponse) -> Result<(), LinkError> {
        self.inner.respond(id, response)
    }

    fn state(&self) -> LinkState {
        self.inner.state()
    }

    fn close(&self) {
        let action = self.when_closed.lock().unwrap().take();
        if let Some(action) = action {
            action();
        }
        self.inner.close();
    }
}

/// An ambassador whose Connect uses these links, one after the other, and tells each time.
pub fn ambassador(links: Vec<Arc<ActingLink>>) -> (RtiAmbassador, mpsc::Receiver<()>) {
    let links = Mutex::new(links.into_iter());
    let (opening, opens) = mpsc::channel();
    let connector = move |_: &RtiConfiguration| -> Result<Arc<dyn RtiLink>, LinkError> {
        let link = links.lock().unwrap().next().expect("a link");
        let _ = opening.send(());
        Ok(link)
    };
    (RtiAmbassador::with_connector(connector), opens)
}

pub fn links(count: usize) -> Vec<Arc<ActingLink>> {
    (0..count)
        .map(|_| Arc::new(ActingLink { inner: MockLink::new(), when_closed: Mutex::default() }))
        .collect()
}

pub fn announce() -> WireCallback {
    WireCallback::AnnounceSynchronizationPoint(proto::AnnounceSynchronizationPoint {
        synchronization_point_label: "point".to_owned(),
        user_supplied_tag: Vec::new().into(),
    })
}

/// Runs an action inside its first callback.
pub struct Acting(pub Option<Action>);

impl FederateAmbassador for Acting {
    fn handle_callback(&mut self, _: Callback) -> CallbackResult {
        if let Some(action) = self.0.take() {
            action();
        }
        Ok(())
    }
}
