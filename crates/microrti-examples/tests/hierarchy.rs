//! Scenario: three federates and a class hierarchy. An RTI discovers object instances and delivers
//! interactions at the class each federate subscribed to (5.1.2, 5.1.3), with the attributes and
//! parameters of that class.

mod common;

use common::{Federate, TestRti};
use microrti_client::{
    AttributeHandleSet, AttributeHandleValueMap, Bytes, Callback, CallbackModel, FomModule,
    ObjectClassHandle, ObjectInstanceHandle, ParameterHandleValueMap, ResignAction,
};
use microrti_encoding::{HLAboolean, HLAunsignedInteger16BE, encode_to_vec};
use microrti_examples::restaurant::{
    CUSTOMER_TRANSACTIONS, DRINK, FlavorType, MAIN_COURSE_SERVED, RESTAURANT_FOM, RESTAURANT_FOM_NAME, SODA,
    WATER, round_state,
};
use microrti_server::TransportKind;

/// A subclass of `Soda`, two levels below `Drink`.
const LIGHT: &str = "HLAobjectRoot.Food.Drink.Soda.Light";

/// Handle of a class and the handles of some of its attributes, as one federate sees them.
fn class_with(federate: &Federate, class: &str, names: &[&str]) -> (ObjectClassHandle, AttributeHandleSet) {
    let handle = federate.rti.get_object_class_handle(class).expect(class);
    let attributes: AttributeHandleSet =
        names.iter().map(|name| federate.rti.get_attribute_handle(&handle, name).expect(name)).collect();
    (handle, attributes)
}

/// Waits for the discovery of the instance called `name`; returns its handle and the class it is
/// discovered as.
fn discovery(federate: &Federate, name: &str) -> (ObjectInstanceHandle, ObjectClassHandle) {
    let found = federate.wait_for(&format!("the discovery of {name}"), |callback| match callback {
        Callback::DiscoverObjectInstance { object_instance_name, .. } => object_instance_name == name,
        _ => false,
    });
    let Callback::DiscoverObjectInstance { object_instance, object_class, .. } = found else {
        unreachable!()
    };
    (object_instance, object_class)
}

#[test]
fn three_federates_discover_and_receive_at_the_class_they_subscribed_to() {
    let rti = TestRti::start();
    let anchor = rti.anchor();
    let owner = Federate::connect(&rti.address(TransportKind::Tcp), None, CallbackModel::Immediate);
    let drinks = Federate::connect(&rti.address(TransportKind::WebSocket), None, CallbackModel::Evoked);
    let sodas = Federate::connect(&rti.address(TransportKind::Tls), Some(&anchor), CallbackModel::Immediate);
    let module = FomModule::content(RESTAURANT_FOM_NAME, RESTAURANT_FOM);
    owner.rti.create_federation_execution("Hierarchy", &module).unwrap();
    for (federate, name) in [(&owner, "Owner"), (&drinks, "Drinks"), (&sodas, "Sodas")] {
        federate.rti.join_federation_execution_with_name(name, "test", "Hierarchy").unwrap();
    }

    // "Drinks" subscribes at Food.Drink and CustomerTransactions, "Sodas" two levels further down.
    let (drink, drink_attributes) = class_with(&drinks, DRINK, &["NumberCups"]);
    drinks.rti.subscribe_object_class_attributes(&drink, &drink_attributes).unwrap();
    let transactions = drinks.rti.get_interaction_class_handle(CUSTOMER_TRANSACTIONS).unwrap();
    drinks.rti.subscribe_interaction_class(&transactions).unwrap();
    let (soda, soda_attributes) = class_with(&sodas, SODA, &["NumberCups", "Flavor"]);
    sodas.rti.subscribe_object_class_attributes(&soda, &soda_attributes).unwrap();
    let served_for_sodas = sodas.rti.get_interaction_class_handle(MAIN_COURSE_SERVED).unwrap();
    sodas.rti.subscribe_interaction_class(&served_for_sodas).unwrap();

    // The owner registers a light soda (a subclass of Soda) and a water.
    let (light, light_attributes) = class_with(&owner, LIGHT, &["NumberCups", "Flavor"]);
    owner.rti.publish_object_class_attributes(&light, &light_attributes).unwrap();
    let (water, water_attributes) = class_with(&owner, WATER, &["NumberCups"]);
    owner.rti.publish_object_class_attributes(&water, &water_attributes).unwrap();
    let light_object = owner.rti.register_object_instance(&light).unwrap();
    let light_name = owner.rti.get_object_instance_name(&light_object).unwrap();
    let water_object = owner.rti.register_object_instance(&water).unwrap();
    let water_name = owner.rti.get_object_instance_name(&water_object).unwrap();

    // Discovered at the subscribed class, which is neither the registered class nor the same for both.
    let (light_for_drinks, known) = discovery(&drinks, &light_name);
    assert_eq!(known, drink);
    assert_eq!(drinks.rti.get_object_class_name(&known).unwrap(), DRINK);
    assert_eq!(drinks.rti.get_known_object_class_handle(&light_for_drinks).unwrap(), drink);
    let (water_for_drinks, known) = discovery(&drinks, &water_name);
    assert_eq!(known, drink);
    let (light_for_sodas, known) = discovery(&sodas, &light_name);
    assert_eq!(known, soda);
    assert_eq!(sodas.rti.get_object_class_name(&known).unwrap(), SODA);
    assert_eq!(sodas.rti.get_known_object_class_handle(&light_for_sodas).unwrap(), soda);
    // The owner still knows its instance as what it registered.
    assert_eq!(owner.rti.get_known_object_class_handle(&light_object).unwrap(), light);

    // One update with both attributes: each subscriber gets the attributes of its class.
    let cups_of = |federate: &Federate, class: &ObjectClassHandle, name: &str| {
        federate.rti.get_attribute_handle(class, name).unwrap()
    };
    let cups = Bytes::from(encode_to_vec(&HLAunsignedInteger16BE(3)));
    let cream = Bytes::from(encode_to_vec(&FlavorType::Cream));
    let update = AttributeHandleValueMap::from([
        (cups_of(&owner, &light, "NumberCups"), cups.clone()),
        (cups_of(&owner, &light, "Flavor"), cream.clone()),
    ]);
    owner.rti.update_attribute_values(&light_object, &update, b"refill").unwrap();
    let reflect = |callback: &Callback| matches!(callback, Callback::ReflectAttributeValues { .. });
    let Callback::ReflectAttributeValues { object_instance, attribute_values, user_supplied_tag, .. } =
        drinks.wait_for("the reflect at Drink", reflect)
    else {
        unreachable!()
    };
    assert_eq!((object_instance, &user_supplied_tag[..]), (light_for_drinks.clone(), &b"refill"[..]));
    assert_eq!(
        attribute_values,
        AttributeHandleValueMap::from([(cups_of(&drinks, &drink, "NumberCups"), cups.clone())])
    );
    let Callback::ReflectAttributeValues { object_instance, attribute_values, .. } =
        sodas.wait_for("the reflect at Soda", reflect)
    else {
        unreachable!()
    };
    let both = AttributeHandleValueMap::from([
        (cups_of(&sodas, &soda, "NumberCups"), cups),
        (cups_of(&sodas, &soda, "Flavor"), cream),
    ]);
    assert_eq!((object_instance, attribute_values), (light_for_sodas.clone(), both));

    // One interaction three levels below CustomerTransactions, with three parameters: the federate
    // subscribed at the top receives a CustomerTransactions without parameters, the other one all of it.
    let served = owner.rti.get_interaction_class_handle(MAIN_COURSE_SERVED).unwrap();
    owner.rti.publish_interaction_class(&served).unwrap();
    let state = round_state(1);
    let parameter = |federate: &Federate, name: &str| {
        let class = federate.rti.get_interaction_class_handle(MAIN_COURSE_SERVED).unwrap();
        federate.rti.get_parameter_handle(&class, name).unwrap()
    };
    let values = [
        ("TemperatureOk", Bytes::from(encode_to_vec(&state.temperature))),
        ("AccuracyOk", Bytes::from(encode_to_vec(&state.accuracy))),
        ("TimelinessOk", Bytes::from(encode_to_vec(&HLAboolean(state.timely)))),
    ];
    let sent: ParameterHandleValueMap =
        values.iter().map(|(name, value)| (parameter(&owner, name), value.clone())).collect();
    owner.rti.send_interaction(&served, &sent, b"table 4").unwrap();
    let interaction = |callback: &Callback| matches!(callback, Callback::ReceiveInteraction { .. });
    let Callback::ReceiveInteraction { interaction_class, parameter_values, user_supplied_tag, .. } =
        drinks.wait_for("the interaction at CustomerTransactions", interaction)
    else {
        unreachable!()
    };
    assert_eq!(interaction_class, transactions);
    assert_eq!(drinks.rti.get_interaction_class_name(&interaction_class).unwrap(), CUSTOMER_TRANSACTIONS);
    assert_eq!((parameter_values.len(), &user_supplied_tag[..]), (0, &b"table 4"[..]));
    let Callback::ReceiveInteraction { interaction_class, parameter_values, .. } =
        sodas.wait_for("the interaction at MainCourseServed", interaction)
    else {
        unreachable!()
    };
    let all: ParameterHandleValueMap =
        values.iter().map(|(name, value)| (parameter(&sodas, name), value.clone())).collect();
    assert_eq!((interaction_class, parameter_values), (served_for_sodas, all));

    // Both instances are deleted, the water first. "Sodas" never knew the water: when the removal of
    // the light soda arrives it has seen one discovery, one removal and nothing about the water.
    owner.rti.delete_object_instance(&water_object, b"").unwrap();
    owner.rti.delete_object_instance(&light_object, b"").unwrap();
    let removal = |of: ObjectInstanceHandle| {
        move |callback: &Callback| match callback {
            Callback::RemoveObjectInstance { object_instance, .. } => *object_instance == of,
            _ => false,
        }
    };
    drinks.wait_for("the removal of the water", removal(water_for_drinks));
    drinks.wait_for("the removal of the light soda", removal(light_for_drinks));
    sodas.wait_for("the removal of the light soda", removal(light_for_sodas));
    assert_eq!(sodas.count(|callback| matches!(callback, Callback::DiscoverObjectInstance { .. })), 1);
    assert_eq!(sodas.count(|callback| matches!(callback, Callback::RemoveObjectInstance { .. })), 1);
    assert_eq!(drinks.count(|callback| matches!(callback, Callback::DiscoverObjectInstance { .. })), 2);
    // The owner is subscribed to nothing: it may get advisories (5.14, 5.16, 6.23 ...) but no data.
    let data = owner.count(|callback| {
        matches!(
            callback,
            Callback::DiscoverObjectInstance { .. }
                | Callback::ReflectAttributeValues { .. }
                | Callback::ReceiveInteraction { .. }
                | Callback::RemoveObjectInstance { .. }
        )
    });
    assert_eq!(data, 0, "the owner is subscribed to nothing: {:?}", owner.callbacks());

    for federate in [&owner, &drinks, &sodas] {
        federate.rti.resign_federation_execution(ResignAction::NoAction).unwrap();
    }
    owner.rti.destroy_federation_execution("Hierarchy").unwrap();
    for federate in [owner, drinks, sodas] {
        federate.rti.disconnect().unwrap();
    }
    let end = rti.wait_until("every session is closed", |status| status.sessions == 0);
    assert_eq!((end.federates, end.federations.len(), end.sessions_lost), (0, 0, 0), "{end:?}");
}
