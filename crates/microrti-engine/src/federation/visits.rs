//! What a service about one object instance costs, counted in object instances visited instead of
//! measured in time: the scans of the federation state report each instance they go through
//! ([`count`]), and a registration, an update, a transfer of ownership or a deletion must report none,
//! however many instances there are.

use std::cell::Cell;
use std::collections::BTreeSet;

use bytes::Bytes;
use microrti_core::{LogicalTime, LogicalTimeInterval};
use microrti_proto as proto;
use microrti_proto::callback_request::CallbackRequest as Callback;

use crate::conn::ConnId;
use crate::convert;
use crate::handles::{AttributeHandle, DimensionHandle, ObjectInstanceHandle, RegionHandle};
use crate::meta::ServiceRequest;
use crate::rti::{Rti, RtiConfig};

thread_local! {
    static VISITS: Cell<usize> = const { Cell::new(0) };
}

/// One more object instance visited by a scan on this thread.
pub(super) fn count() {
    VISITS.with(|visits| visits.set(visits.get() + 1));
}

const RESTAURANT: &[u8] = include_bytes!("../../../../fom/RestaurantFOMmodule-2025.xml");
const SODA: &str = "HLAobjectRoot.Food.Drink.Soda";

/// An RTI, a federate that owns `Soda` instances and two that discover them, one at a reduced rate.
struct Scene {
    rti: Rti,
    owner: ConnId,
    others: [ConnId; 2],
    class: Option<proto::ObjectClassHandle>,
    /// `NumberCups` and `Flavor`, both with timestamp order as preferred order type.
    cups: AttributeHandle,
    flavor: AttributeHandle,
}

impl Scene {
    /// The response to a service, and how many object instances its scans visited, commit included.
    fn counted<R: ServiceRequest>(&mut self, conn: ConnId, request: R) -> (R::Response, usize) {
        VISITS.with(|visits| visits.set(0));
        let request = proto::CallRequest { call_request: Some(request.into_call_request()) };
        let response = self.rti.call(conn, request).call_response.expect("a response");
        let visits = VISITS.with(Cell::get);
        match R::response_from(response) {
            Ok(response) => (response, visits),
            Err(other) => panic!("{}: {other:?}", R::meta().request),
        }
    }

    fn call<R: ServiceRequest>(&mut self, conn: ConnId, request: R) -> R::Response {
        self.counted(conn, request).0
    }

    fn new(instances: usize) -> Scene {
        let mut rti = Rti::new(RtiConfig::default());
        let conns = [(); 3].map(|()| rti.open_connection());
        let [owner, one, two] = conns;
        let nothing = AttributeHandle(0);
        let mut scene = Scene { rti, owner, others: [one, two], class: None, cups: nothing, flavor: nothing };
        let file = proto::FileFomModule { name: "R.xml".into(), content: Bytes::from_static(RESTAURANT) };
        for conn in conns {
            scene.call(conn, proto::ConnectRequest {});
            if conn == owner {
                let module = proto::fom_module::FomModule::File(file.clone());
                let fom_module = Some(proto::FomModule { fom_module: Some(module) });
                let federation_name = "F".to_owned();
                scene.call(conn, proto::CreateFederationExecutionRequest { federation_name, fom_module });
            }
            let request = proto::JoinFederationExecutionRequest {
                federate_type: "test".into(),
                federation_name: "F".into(),
            };
            scene.call(conn, request);
        }
        let request = proto::GetObjectClassHandleRequest { object_class_name: SODA.into() };
        scene.class = scene.call(owner, request).result;
        let mut attribute = |name: &str| {
            let object_class = scene.class.clone();
            let request = proto::GetAttributeHandleRequest { object_class, attribute_name: name.to_owned() };
            AttributeHandle::from_proto(scene.call(owner, request).result.as_ref()).expect("an attribute")
        };
        (scene.cups, scene.flavor) = (attribute("NumberCups"), attribute("Flavor"));
        let (object_class, attributes) = (scene.class.clone(), scene.both());
        for conn in [owner, one] {
            let (object_class, attributes) = (object_class.clone(), attributes.clone());
            scene.call(conn, proto::PublishObjectClassAttributesRequest { object_class, attributes });
        }
        for (conn, update_rate_designator) in [(one, ""), (two, "Low")] {
            let (object_class, attributes) = (object_class.clone(), attributes.clone());
            if update_rate_designator.is_empty() {
                scene.call(conn, proto::SubscribeObjectClassAttributesRequest { object_class, attributes });
            } else {
                let update_rate_designator = update_rate_designator.to_owned();
                let request = proto::SubscribeObjectClassAttributesWithRateRequest {
                    object_class,
                    attributes,
                    update_rate_designator,
                };
                scene.call(conn, request);
            }
        }
        for _ in 0..instances {
            let instance = scene.register().0;
            scene.update(instance);
        }
        scene
    }

    fn both(&self) -> Option<proto::AttributeHandleSet> {
        Some(convert::encode_handle_set([self.cups, self.flavor]))
    }

    fn register(&mut self) -> (ObjectInstanceHandle, usize) {
        let request = proto::RegisterObjectInstanceRequest { object_class: self.class.clone() };
        let (response, visits) = self.counted(self.owner, request);
        (ObjectInstanceHandle::from_proto(response.result.as_ref()).expect("an instance"), visits)
    }

    fn update(&mut self, instance: ObjectInstanceHandle) -> usize {
        let values = [(self.cups, Bytes::from_static(b"3")), (self.flavor, Bytes::from_static(b"7"))];
        let request = proto::UpdateAttributeValuesRequest {
            object_instance: Some(instance.to_proto()),
            attribute_values: Some(convert::encode_attribute_values(values)),
            user_supplied_tag: Bytes::new(),
        };
        self.counted(self.owner, request).1
    }

    /// How many callbacks of the kind `wanted` each of the two others got since the last look.
    fn told(&mut self, wanted: impl Fn(&Callback) -> bool) -> [usize; 2] {
        self.others.map(|conn| {
            let callbacks = self.rti.take_callbacks(conn);
            callbacks.iter().filter_map(|c| c.callback_request.as_ref()).filter(|c| wanted(c)).count()
        })
    }
}

fn time(value: f64) -> Option<proto::LogicalTime> {
    Some(convert::encode_time(LogicalTime::Float64(value)))
}

/// Every service below does its work for the one instance (the callbacks prove it) and goes through no
/// other, in receive and in timestamp order, with regions and with ownership.
#[test]
fn a_service_about_one_instance_goes_through_no_other() {
    let mut scene = Scene::new(30);
    let [one, two] = scene.others;
    let owner = scene.owner;
    let tag = Bytes::new;
    scene.told(|_| true);

    let (instance, visits) = scene.register();
    assert_eq!(scene.told(|c| matches!(c, Callback::DiscoverObjectInstance(_))), [1, 1]);
    assert_eq!(visits, 0, "Register Object Instance (6.8)");
    let object_instance = Some(instance.to_proto());

    let visits = scene.update(instance);
    assert_eq!(scene.told(|c| matches!(c, Callback::ReflectAttributeValues(_))), [1, 1]);
    assert_eq!(visits, 0, "Update Attribute Values (6.10)");

    // Regions: a registration with regions, and other regions for the updates (9.5, 9.6).
    let request = proto::GetDimensionHandleRequest { dimension_name: "SodaFlavor".into() };
    let dimension = scene.call(owner, request).result;
    let dimensions: BTreeSet<_> = DimensionHandle::from_proto(dimension.as_ref()).into_iter().collect();
    let regions: Vec<RegionHandle> = (0..2)
        .map(|lower| {
            let request = proto::CreateRegionRequest {
                dimensions: Some(convert::encode_handle_set(dimensions.clone())),
            };
            let region = scene.call(owner, request).result;
            let range_bounds = Some(proto::RangeBounds { lower, upper: lower + 1 });
            let request = proto::SetRangeBoundsRequest {
                region: region.clone(),
                dimension: dimension.clone(),
                range_bounds,
            };
            scene.call(owner, request);
            let region = RegionHandle::from_proto(region.as_ref()).expect("a region");
            let regions = Some(convert::encode_handle_set([region]));
            scene.call(owner, proto::CommitRegionModificationsRequest { regions });
            region
        })
        .collect();
    let with = |region: usize| {
        let pair = (BTreeSet::from([scene.flavor]), BTreeSet::from([regions[region]]));
        Some(convert::encode_attribute_region_pairs([pair]))
    };
    let (first, second) = (with(0), with(1));
    let object_class = scene.class.clone();
    let request =
        proto::RegisterObjectInstanceWithRegionsRequest { object_class, attributes_and_regions: first };
    let (response, visits) = scene.counted(owner, request);
    assert_eq!(scene.told(|c| matches!(c, Callback::DiscoverObjectInstance(_))), [1, 1]);
    assert_eq!(visits, 0, "Register Object Instance With Regions (9.5)");
    let request = proto::AssociateRegionsForUpdatesRequest {
        object_instance: response.result,
        attributes_and_regions: second,
    };
    assert_eq!(scene.counted(owner, request).1, 0, "Associate Regions For Updates (9.6)");

    // Ownership: given up by the owner, taken by a subscriber (7.2, 7.9).
    let attributes = scene.both();
    let request = proto::UnconditionalAttributeOwnershipDivestitureRequest {
        object_instance: object_instance.clone(),
        attributes: attributes.clone(),
        user_supplied_tag: tag(),
    };
    let visits = scene.counted(owner, request).1;
    assert_eq!(visits, 0, "Unconditional Attribute Ownership Divestiture (7.2)");
    let request = proto::AttributeOwnershipAcquisitionIfAvailableRequest {
        object_instance: object_instance.clone(),
        desired_attributes: attributes,
        user_supplied_tag: tag(),
    };
    let visits = scene.counted(one, request).1;
    let acquired = |c: &Callback| matches!(c, Callback::AttributeOwnershipAcquisitionNotification(_));
    assert_eq!(scene.told(acquired), [1, 0]);
    assert_eq!(visits, 0, "Attribute Ownership Acquisition If Available (7.9)");

    // Deletion in receive order (6.16).
    let request = proto::DeleteObjectInstanceRequest { object_instance, user_supplied_tag: tag() };
    let visits = scene.counted(owner, request).1;
    assert_eq!(scene.told(|c| matches!(c, Callback::RemoveObjectInstance(_))), [1, 1]);
    assert_eq!(visits, 0, "Delete Object Instance (6.16)");

    // Deletion in timestamp order (6.16.4 c): scheduled, then done when the time comes, and every service
    // in between commits while it is pending.
    let lookahead = Some(convert::encode_interval(LogicalTimeInterval::Float64(1.0)));
    scene.call(owner, proto::EnableTimeRegulationRequest { lookahead });
    scene.call(one, proto::EnableTimeConstrainedRequest {});
    scene.call(two, proto::EnableTimeConstrainedRequest {});
    scene.told(|_| true);
    let object_instance = Some(ObjectInstanceHandle(1).to_proto());
    let request = proto::DeleteObjectInstanceWithTimeRequest {
        object_instance,
        user_supplied_tag: tag(),
        time: time(5.0),
    };
    let (response, visits) = scene.counted(owner, request);
    assert!(response.result.expect("a result").retraction_handle_is_valid, "sent in timestamp order");
    assert_eq!(visits, 0, "Delete Object Instance (6.16) in timestamp order");
    assert_eq!(scene.update(ObjectInstanceHandle(2)), 0, "an update while a deletion is scheduled");
    for conn in [owner, one, two] {
        let visits = scene.counted(conn, proto::TimeAdvanceRequestRequest { time: time(6.0) }).1;
        assert_eq!(visits, 0, "Time Advance Request (8.8) that completes a deletion");
    }
    let removed = |c: &Callback| matches!(c, Callback::RemoveObjectInstanceWithTime(_));
    assert_eq!(scene.told(removed), [1, 1]);
    let left = scene.rti.inspect_objects("F").expect("the federation execution");
    assert!(left.iter().all(|object| object.handle != ObjectInstanceHandle(1)), "deleted");
}

/// The counter counts: a subscription concerns every instance, and visits more of them when there are more.
#[test]
fn a_subscription_goes_through_the_instances() {
    let visits = [10, 20].map(|instances| {
        let mut scene = Scene::new(instances);
        let request = proto::SubscribeObjectClassAttributesRequest {
            object_class: scene.class.clone(),
            attributes: scene.both(),
        };
        let visits = scene.counted(scene.others[0], request).1;
        assert!(visits >= instances, "{visits} visits for {instances} instances");
        visits
    });
    assert!(visits[1] > visits[0], "{visits:?}");
}
