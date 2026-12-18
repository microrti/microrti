//! What the integration tests share: a gateway running against an RTI in the test process, a DIS peer on
//! the loopback interface (the "simulator"), and a test federate in the same federation execution.

#![allow(dead_code)]

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant, SystemTime};

use microrti_client::embedded::{EmbeddedRti, RtiConfig};
use microrti_client::{
    AttributeHandleValueMap, Callback, CallbackFn, CallbackModel, FomModule, ObjectInstanceHandle,
    RtiAmbassador, RtiConfiguration,
};
use microrti_dis_gateway::app::{AmbassadorFactory, Gateway};
use microrti_dis_gateway::bridge::Stats;
use microrti_dis_gateway::config::Config;
use microrti_dis_gateway::dis::frame::{PduHeader, SplitOptions, split};
use microrti_dis_gateway::dis::pdu::{self, Body, Pdu};
use microrti_dis_gateway::dis::timestamp::timestamp_at;
use microrti_dis_gateway::hla::HandleTable;
use microrti_dis_gateway::net::NetMode;
use microrti_dis_gateway::rpr::names::test_fom_module;
use microrti_dis_gateway::rpr::{AttributeValues, InteractionClass, ObjectClass, ParameterValues};
use tokio::net::UdpSocket;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

/// How long a test waits for something that should happen.
pub const WAIT: Duration = Duration::from_secs(20);

static COUNTER: AtomicUsize = AtomicUsize::new(0);

/// A name no other test uses in this process.
pub fn unique(prefix: &str) -> String {
    format!("{prefix}-{}-{}", std::process::id(), COUNTER.fetch_add(1, Ordering::SeqCst))
}

/// A file removed when dropped.
pub struct TempFile(pub PathBuf);

impl TempFile {
    pub fn new(name: &str, content: &str) -> TempFile {
        let path = std::env::temp_dir().join(unique(name));
        std::fs::write(&path, content).expect("write a temporary file");
        TempFile(path)
    }
}

impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// The test FOM module, as a file the gateway reads.
pub fn test_fom_file() -> TempFile {
    TempFile::new("dis-gateway-test-fom.xml", &test_fom_module())
}

/// A gateway configuration for the loopback interface: the gateway listens on an ephemeral port and
/// sends to `peer`; short timings.
pub fn config(federation: &str, fom: &TempFile, peer: SocketAddr) -> Config {
    let mut config = Config::default();
    config.dis.mode = NetMode::Unicast;
    config.dis.bind_address = [127, 0, 0, 1].into();
    config.dis.port = 0;
    config.dis.destinations = vec![peer];
    config.hla.federation = federation.to_owned();
    config.hla.federate_name = unique("gateway");
    config.hla.fom_modules = vec![fom.0.display().to_string()];
    config.timing.tick = 0.02;
    config.timing.stats_interval = 0.0;
    config
}

/// A running gateway with its DIS peer.
pub struct Harness {
    pub federation: String,
    pub embedded: Option<EmbeddedRti>,
    pub peer: UdpSocket,
    pub gateway: SocketAddr,
    stop: Option<oneshot::Sender<()>>,
    task: JoinHandle<anyhow::Result<Stats>>,
    _fom: TempFile,
}

impl Harness {
    /// A gateway on an RTI embedded in the test; `customize` may change its configuration.
    pub async fn start(customize: impl FnOnce(&mut Config)) -> Harness {
        let embedded = EmbeddedRti::new(RtiConfig::default());
        let factory_rti = embedded.clone();
        let factory: AmbassadorFactory = Arc::new(move || factory_rti.ambassador());
        Harness::start_with(factory, Some(embedded), customize).await
    }

    /// A gateway joining the federation execution `federation` of an RTI embedded in the test, which may
    /// exist already.
    pub async fn start_on(
        embedded: EmbeddedRti,
        federation: &str,
        customize: impl FnOnce(&mut Config),
    ) -> Harness {
        let factory_rti = embedded.clone();
        let factory: AmbassadorFactory = Arc::new(move || factory_rti.ambassador());
        let name = federation.to_owned();
        let mut harness = Harness::start_with(factory, Some(embedded), |config| {
            config.hla.federation = name;
            customize(config);
        })
        .await;
        harness.federation = federation.to_owned();
        harness
    }

    /// A gateway whose ambassadors come from `factory`.
    pub async fn start_with(
        factory: AmbassadorFactory,
        embedded: Option<EmbeddedRti>,
        customize: impl FnOnce(&mut Config),
    ) -> Harness {
        let peer = UdpSocket::bind("127.0.0.1:0").await.expect("bind the DIS peer");
        let fom = test_fom_file();
        let federation = unique("dis");
        let mut config = config(&federation, &fom, peer.local_addr().expect("peer address"));
        customize(&mut config);
        let gateway = Gateway::start(config, factory).await.expect("start the gateway");
        let address = gateway.local_addr().expect("gateway address");
        let (stop, stopped) = oneshot::channel();
        let task = tokio::spawn(gateway.run(async {
            let _ = stopped.await;
        }));
        Harness { federation, embedded, peer, gateway: address, stop: Some(stop), task, _fom: fom }
    }

    /// Sends a datagram to the gateway.
    pub async fn send_raw(&self, datagram: &[u8]) {
        self.peer.send_to(datagram, self.gateway).await.expect("send to the gateway");
    }

    /// Sends one PDU to the gateway.
    pub async fn send(&self, body: &Body, version: u8) -> Vec<u8> {
        let octets = encode(body, version, 1);
        self.send_raw(&octets).await;
        octets
    }

    /// The next PDU from the gateway that `pick` accepts, within `WAIT`.
    pub async fn receive(&self, mut pick: impl FnMut(&Pdu, &[u8]) -> bool) -> Option<(Pdu, Vec<u8>)> {
        let deadline = tokio::time::Instant::now() + WAIT;
        let mut buffer = vec![0u8; 65_536];
        loop {
            let received = tokio::time::timeout_at(deadline, self.peer.recv_from(&mut buffer)).await;
            let Ok(Ok((length, _))) = received else { return None };
            let datagram = buffer[..length].to_vec();
            let cut = split(&datagram, &SplitOptions::default());
            for frame in &cut.frames {
                if let Ok(Some(pdu)) = pdu::decode(frame)
                    && pick(&pdu, frame.octets)
                {
                    return Some((pdu, frame.octets.to_vec()));
                }
            }
        }
    }

    /// Stops the gateway and returns its counters.
    pub async fn stop(mut self) -> Stats {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        tokio::time::timeout(WAIT, self.task).await.expect("the gateway stops").expect("join").expect("run")
    }

    /// Stops the gateway; its counters and the PDUs it sent that were not read yet.
    pub async fn stop_collecting(mut self) -> (Stats, Vec<Pdu>) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        let task = std::mem::replace(&mut self.task, tokio::spawn(async { Ok(Stats::default()) }));
        let stats =
            tokio::time::timeout(WAIT, task).await.expect("the gateway stops").expect("join").expect("run");
        let mut buffer = vec![0u8; 65_536];
        let mut pdus = Vec::new();
        // Loopback datagrams are in the socket as soon as they are sent.
        while let Ok((length, _)) = self.peer.try_recv_from(&mut buffer) {
            for frame in &split(&buffer[..length], &SplitOptions::default()).frames {
                if let Ok(Some(pdu)) = pdu::decode(frame) {
                    pdus.push(pdu);
                }
            }
        }
        (stats, pdus)
    }

    /// A test federate in the gateway's federation execution (embedded RTI).
    pub fn federate(&self) -> TestFederate {
        let embedded = self.embedded.as_ref().expect("an embedded RTI");
        TestFederate::join(embedded.ambassador(), &self.federation)
    }
}

/// Encodes a PDU as a simulator would.
pub fn encode(body: &Body, version: u8, exercise: u8) -> Vec<u8> {
    let header = PduHeader {
        version,
        exercise,
        pdu_type: body.pdu_type(),
        family: body.family(),
        timestamp: timestamp_at(SystemTime::now(), false),
        length: 0,
        status: 0,
    };
    pdu::encode(&header, body).expect("encode")
}

/// A federate of the test, with every callback queued.
pub struct TestFederate {
    pub rti: RtiAmbassador,
    callbacks: Receiver<Callback>,
    pub table: HandleTable,
}

impl TestFederate {
    /// Connects, joins, subscribes to every RPR class the gateway knows and publishes them.
    pub fn join(rti: RtiAmbassador, federation: &str) -> TestFederate {
        TestFederate::join_with(rti, federation, None)
    }

    /// [`TestFederate::join`] with an RTI configuration (the address of a networked RTI).
    pub fn join_with(
        rti: RtiAmbassador,
        federation: &str,
        configuration: Option<&RtiConfiguration>,
    ) -> TestFederate {
        // The services block; a networked link blocks on a runtime of its own, which a test task must
        // not do on its own thread.
        tokio::task::block_in_place(|| TestFederate::join_blocking(rti, federation, configuration))
    }

    fn join_blocking(
        rti: RtiAmbassador,
        federation: &str,
        configuration: Option<&RtiConfiguration>,
    ) -> TestFederate {
        let (sender, callbacks) = mpsc::channel();
        let federate = CallbackFn::new(move |callback: Callback| {
            let _ = sender.send(callback);
            Ok(())
        });
        match configuration {
            Some(configuration) => rti
                .connect_with_configuration(federate, CallbackModel::Immediate, configuration)
                .expect("connect"),
            None => rti.connect(federate, CallbackModel::Immediate).expect("connect"),
        };
        rti.join_federation_execution_with_name(&unique("observer"), "test", federation).expect("join");
        let table = HandleTable::resolve(&rti);
        assert!(table.missing.is_empty(), "the test module lacks {:?}", table.missing);
        for class in ObjectClass::ALL {
            let handle = table.class(class).expect("class").clone();
            let attributes = table.attributes_of_class(class);
            if attributes.is_empty() || class == ObjectClass::EmbeddedSystem {
                continue;
            }
            rti.subscribe_object_class_attributes(&handle, &attributes).expect("subscribe");
            rti.publish_object_class_attributes(&handle, &attributes).expect("publish");
        }
        for class in InteractionClass::ALL {
            let handle = table.interaction(class).expect("interaction").clone();
            rti.subscribe_interaction_class(&handle).expect("subscribe");
            rti.publish_interaction_class(&handle).expect("publish");
        }
        TestFederate { rti, callbacks, table }
    }

    /// Waits for the callback `pick` accepts, dropping the others. `None` after `WAIT`.
    pub fn wait_for<T>(&self, mut pick: impl FnMut(&Callback) -> Option<T>) -> Option<T> {
        let deadline = Instant::now() + WAIT;
        tokio::task::block_in_place(|| {
            loop {
                let left = deadline.saturating_duration_since(Instant::now());
                match self.callbacks.recv_timeout(left) {
                    Ok(callback) => {
                        if let Some(found) = pick(&callback) {
                            return Some(found);
                        }
                    }
                    Err(_) => return None,
                }
            }
        })
    }

    /// Every callback queued now, without waiting.
    pub fn drain(&self) -> Vec<Callback> {
        self.callbacks.try_iter().collect()
    }

    /// Waits for the discovery of an object named `name`; its handle and class.
    pub fn discovered(&self, name: &str) -> Option<(ObjectInstanceHandle, ObjectClass)> {
        self.wait_for(|callback| match callback {
            Callback::DiscoverObjectInstance {
                object_instance, object_class, object_instance_name, ..
            } if object_instance_name == name => {
                Some((object_instance.clone(), self.table.class_of(object_class)?))
            }
            _ => None,
        })
    }

    /// Waits for a reflection of `object` with `attribute` among its values; the values by name.
    pub fn reflected_with(
        &self,
        object: &ObjectInstanceHandle,
        class: ObjectClass,
        attribute: microrti_dis_gateway::rpr::AttributeName,
    ) -> Option<AttributeValues> {
        self.wait_for(|callback| match callback {
            Callback::ReflectAttributeValues { object_instance, attribute_values, .. }
                if object_instance == object =>
            {
                let values = self.table.to_names(class, attribute_values);
                values.contains_key(&attribute).then_some(values)
            }
            _ => None,
        })
    }

    /// Waits for an interaction of `class`; its values by name.
    pub fn received(&self, class: InteractionClass) -> Option<ParameterValues> {
        let handle = self.table.interaction(class)?.clone();
        self.wait_for(|callback| match callback {
            Callback::ReceiveInteraction { interaction_class, parameter_values, .. }
                if *interaction_class == handle =>
            {
                Some(self.table.parameters_to_names(class, parameter_values))
            }
            _ => None,
        })
    }

    /// Registers an object of `class` with `values`.
    pub fn register(&self, class: ObjectClass, values: &AttributeValues) -> ObjectInstanceHandle {
        let handle = self.table.class(class).expect("class").clone();
        let object =
            tokio::task::block_in_place(|| self.rti.register_object_instance(&handle)).expect("register");
        self.update(&object, class, values);
        object
    }

    /// Updates attributes of an object of `class`.
    pub fn update(&self, object: &ObjectInstanceHandle, class: ObjectClass, values: &AttributeValues) {
        let values: AttributeHandleValueMap = self.table.to_handles(class, values);
        tokio::task::block_in_place(|| self.rti.update_attribute_values(object, &values, b""))
            .expect("update");
    }

    /// Sends an interaction.
    pub fn send(&self, class: InteractionClass, values: &ParameterValues) {
        let handle = self.table.interaction(class).expect("interaction").clone();
        let values = self.table.parameters_to_handles(class, values);
        tokio::task::block_in_place(|| self.rti.send_interaction(&handle, &values, b"")).expect("send");
    }

    /// The name of an object.
    pub fn name(&self, object: &ObjectInstanceHandle) -> String {
        tokio::task::block_in_place(|| self.rti.get_object_instance_name(object)).expect("name")
    }
}

/// The FOM module of the test for a federate that creates the federation itself.
pub fn test_fom() -> FomModule {
    FomModule::content("DisGatewayTest.xml", test_fom_module())
}

/// The PDU body of a decoded PDU.
pub fn body(pdu: &Pdu) -> &Body {
    &pdu.body
}

use microrti_dis_gateway::dis::pdu::{DeadReckoningParameters, EntityState, Marking};
use microrti_dis_gateway::dis::wire::{EntityId, EntityType, Orientation, Vec3f32, Vec3f64};
use microrti_dis_gateway::geo::{Geodetic, LocalAttitude, geodetic_to_ecef};

/// An Entity State of a ground vehicle at a synthetic point over the North Atlantic (35 N, 40 W), moving
/// east at 10 m/s.
pub fn ground_vehicle(id: EntityId) -> EntityState {
    let (latitude, longitude) = (35.0f64.to_radians(), (-40.0f64).to_radians());
    let position = geodetic_to_ecef(Geodetic { latitude, longitude, height: 100.0 });
    let euler = LocalAttitude::from_degrees(90.0, 0.0, 0.0).to_euler(latitude, longitude);
    let east = microrti_dis_gateway::geo::ned_to_ecef(
        microrti_dis_gateway::geo::Vector3::new(0.0, 10.0, 0.0),
        latitude,
        longitude,
    );
    EntityState {
        entity_id: id,
        force_id: 1,
        entity_type: EntityType {
            kind: 1,
            domain: 1,
            country: 225,
            category: 1,
            subcategory: 1,
            specific: 3,
            extra: 0,
        },
        alternative_type: EntityType {
            kind: 1,
            domain: 1,
            country: 225,
            category: 1,
            subcategory: 1,
            specific: 3,
            extra: 0,
        },
        velocity: Vec3f32::new(east.x as f32, east.y as f32, east.z as f32),
        location: Vec3f64::new(position.x, position.y, position.z),
        orientation: Orientation { psi: euler.psi as f32, theta: euler.theta as f32, phi: euler.phi as f32 },
        appearance: (1 << 22) | (1 << 12),
        dead_reckoning: DeadReckoningParameters { algorithm: 2, ..DeadReckoningParameters::default() },
        marking: Marking::ascii("TANK-01"),
        capabilities: 0,
        variable_parameters: Vec::new(),
    }
}
