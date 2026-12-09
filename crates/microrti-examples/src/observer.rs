//! A subscriber that explains what it receives: callbacks in, [`Event`]s with class, attribute and
//! parameter names and decoded values out.
//!
//! Names come from the RTI (the support services of clause 10), data types from the FOM modules of a
//! [`FomModel`]. The two meet at the names, so the observer works with any RTI and with whatever handles
//! it gives out.

use std::collections::BTreeMap;
use std::fmt;

use microrti_client::{
    AttributeHandle, AttributeHandleSet, AttributeHandleValueMap, Callback, FederateHandle,
    InteractionClassHandle, ObjectClassHandle, ObjectInstanceHandle, ParameterHandle,
    ParameterHandleValueMap, RtiAmbassador, RtiError, RtiResult,
};
use serde_json::json;

use crate::model::{Decoded, FomModel};
use microrti_cli::session::hex;

/// What a subscriber is told about, with names instead of handles and values decoded.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// Discover Object Instance (6.9).
    Discover {
        /// Name of the object instance.
        object: String,
        /// Fully qualified name of the class the instance is known as: the subscribed class.
        class: String,
        /// Name of the federate that registered the instance.
        federate: String,
    },
    /// Reflect Attribute Values (6.11).
    Reflect {
        /// Name of the object instance.
        object: String,
        /// Fully qualified name of the class the instance is known as.
        class: String,
        /// Attribute names and values.
        attributes: Vec<(String, Decoded)>,
        /// Name of the federate that sent the update.
        federate: String,
        /// The user-supplied tag.
        tag: Vec<u8>,
        /// The timestamp, when the update has one.
        time: Option<String>,
    },
    /// Receive Interaction (6.13).
    Interaction {
        /// Fully qualified name of the class the interaction is received as: the subscribed class.
        class: String,
        /// Parameter names and values.
        parameters: Vec<(String, Decoded)>,
        /// Name of the federate that sent the interaction.
        federate: String,
        /// The user-supplied tag.
        tag: Vec<u8>,
        /// The timestamp, when the interaction has one.
        time: Option<String>,
    },
    /// Remove Object Instance (6.17).
    Remove {
        /// Name of the object instance.
        object: String,
        /// Fully qualified name of the class the instance was known as.
        class: String,
        /// Name of the federate that deleted the instance.
        federate: String,
        /// The timestamp, when the deletion has one.
        time: Option<String>,
    },
}

/// A tag as text when it is printable, otherwise as `0x` and hexadecimal digits.
fn tag_text(tag: &[u8]) -> String {
    match std::str::from_utf8(tag) {
        Ok(text) if !text.chars().any(char::is_control) => text.to_owned(),
        _ => format!("0x{}", hex(tag)),
    }
}

impl Event {
    /// The kind of event: `discover`, `reflect`, `interaction` or `remove`.
    pub fn kind(&self) -> &'static str {
        match self {
            Event::Discover { .. } => "discover",
            Event::Reflect { .. } => "reflect",
            Event::Interaction { .. } => "interaction",
            Event::Remove { .. } => "remove",
        }
    }

    /// The event as one JSON object: `event` (the kind), `class`, `federate`, and according to the kind
    /// `object`, `attributes` or `parameters` (objects from name to value, in the JSON shapes of the FOM
    /// codec), `tag` when it is not empty and `time` when there is a timestamp.
    pub fn to_json(&self) -> serde_json::Value {
        let values = |values: &[(String, Decoded)]| -> serde_json::Value {
            values
                .iter()
                .map(|(name, value)| (name.clone(), value.to_json()))
                .collect::<serde_json::Map<_, _>>()
                .into()
        };
        let mut json = match self {
            Event::Discover { object, class, federate } => {
                json!({ "object": object, "class": class, "federate": federate })
            }
            Event::Reflect { object, class, attributes, federate, .. } => {
                let attributes = values(attributes);
                json!({ "object": object, "class": class, "federate": federate, "attributes": attributes })
            }
            Event::Interaction { class, parameters, federate, .. } => {
                json!({ "class": class, "federate": federate, "parameters": values(parameters) })
            }
            Event::Remove { object, class, federate, .. } => {
                json!({ "object": object, "class": class, "federate": federate })
            }
        };
        json["event"] = self.kind().into();
        let (tag, time) = match self {
            Event::Discover { .. } => (None, None),
            Event::Reflect { tag, time, .. } | Event::Interaction { tag, time, .. } => {
                (Some(tag), time.as_ref())
            }
            Event::Remove { time, .. } => (None, time.as_ref()),
        };
        if let Some(tag) = tag.filter(|tag| !tag.is_empty()) {
            json["tag"] = tag_text(tag).into();
        }
        if let Some(time) = time {
            json["time"] = time.clone().into();
        }
        json
    }
}

impl fmt::Display for Event {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let list = |f: &mut fmt::Formatter<'_>, values: &[(String, Decoded)]| -> fmt::Result {
            values.iter().try_for_each(|(name, value)| write!(f, " {name}={value}"))
        };
        match self {
            Event::Discover { object, class, federate } => {
                write!(f, "discover    {object} class={class} federate={federate}")
            }
            Event::Reflect { object, class, attributes, federate, .. } => {
                write!(f, "reflect     {object} class={class} federate={federate}")?;
                list(f, attributes)
            }
            Event::Interaction { class, parameters, federate, .. } => {
                write!(f, "interaction {class} federate={federate}")?;
                list(f, parameters)
            }
            Event::Remove { object, class, federate, .. } => {
                write!(f, "remove      {object} class={class} federate={federate}")
            }
        }
    }
}

struct KnownObject {
    name: String,
    class: ObjectClassHandle,
    class_name: String,
}

/// Subscribes to classes by name and turns the callbacks that follow into [`Event`]s.
pub struct Observer {
    model: FomModel,
    objects: BTreeMap<ObjectInstanceHandle, KnownObject>,
    object_classes: BTreeMap<ObjectClassHandle, String>,
    interaction_classes: BTreeMap<InteractionClassHandle, String>,
    attributes: BTreeMap<(ObjectClassHandle, AttributeHandle), String>,
    parameters: BTreeMap<(InteractionClassHandle, ParameterHandle), String>,
    federates: BTreeMap<FederateHandle, String>,
}

impl Observer {
    /// An observer that decodes values with the data types of `model`.
    pub fn new(model: FomModel) -> Self {
        Observer {
            model,
            objects: BTreeMap::new(),
            object_classes: BTreeMap::new(),
            interaction_classes: BTreeMap::new(),
            attributes: BTreeMap::new(),
            parameters: BTreeMap::new(),
            federates: BTreeMap::new(),
        }
    }

    /// The FOM modules the observer decodes with.
    pub fn model(&self) -> &FomModel {
        &self.model
    }

    /// Subscribes to every attribute the FOM modules define for an object class (5.8). Returns the
    /// number of attributes. Instances of subclasses that are not subscribed themselves are discovered
    /// as instances of this class.
    pub fn subscribe_object_class(&mut self, rti: &RtiAmbassador, class: &str) -> RtiResult<usize> {
        let handle = rti.get_object_class_handle(class)?;
        let mut attributes = AttributeHandleSet::new();
        for name in self.model.attribute_names(class) {
            attributes.insert(rti.get_attribute_handle(&handle, &name)?);
        }
        rti.subscribe_object_class_attributes(&handle, &attributes)?;
        Ok(attributes.len())
    }

    /// Subscribes to an interaction class (5.10). Interactions of subclasses that are not subscribed
    /// themselves are received as interactions of this class, with its parameters only.
    pub fn subscribe_interaction_class(&mut self, rti: &RtiAmbassador, class: &str) -> RtiResult<()> {
        let handle = rti.get_interaction_class_handle(class)?;
        rti.subscribe_interaction_class(&handle)
    }

    /// Explains a callback. `None` for callbacks that are no discover, reflect, interaction or remove.
    pub fn explain(&mut self, rti: &RtiAmbassador, callback: Callback) -> Option<Event> {
        match callback {
            Callback::DiscoverObjectInstance {
                object_instance,
                object_class,
                object_instance_name,
                producing_federate,
            } => {
                let class_name = self.object_class_name(rti, &object_class);
                let known = KnownObject {
                    name: object_instance_name.clone(),
                    class: object_class,
                    class_name: class_name.clone(),
                };
                self.objects.insert(object_instance, known);
                let federate = self.federate_name(rti, &producing_federate);
                Some(Event::Discover { object: object_instance_name, class: class_name, federate })
            }
            Callback::ReflectAttributeValues {
                object_instance,
                attribute_values,
                user_supplied_tag,
                producing_federate,
                ..
            } => self.reflect(
                rti,
                object_instance,
                &attribute_values,
                &user_supplied_tag,
                &producing_federate,
                None,
            ),
            Callback::ReflectAttributeValuesWithTime {
                object_instance,
                attribute_values,
                user_supplied_tag,
                producing_federate,
                time,
                ..
            } => {
                let time = Some(format!("{time:?}"));
                self.reflect(
                    rti,
                    object_instance,
                    &attribute_values,
                    &user_supplied_tag,
                    &producing_federate,
                    time,
                )
            }
            Callback::ReceiveInteraction {
                interaction_class,
                parameter_values,
                user_supplied_tag,
                producing_federate,
                ..
            } => Some(self.receive(
                rti,
                interaction_class,
                &parameter_values,
                &user_supplied_tag,
                &producing_federate,
                None,
            )),
            Callback::ReceiveInteractionWithTime {
                interaction_class,
                parameter_values,
                user_supplied_tag,
                producing_federate,
                time,
                ..
            } => {
                let time = Some(format!("{time:?}"));
                Some(self.receive(
                    rti,
                    interaction_class,
                    &parameter_values,
                    &user_supplied_tag,
                    &producing_federate,
                    time,
                ))
            }
            Callback::RemoveObjectInstance { object_instance, producing_federate, .. } => {
                self.remove(rti, &object_instance, &producing_federate, None)
            }
            Callback::RemoveObjectInstanceWithTime { object_instance, producing_federate, time, .. } => {
                self.remove(rti, &object_instance, &producing_federate, Some(format!("{time:?}")))
            }
            _ => None,
        }
    }

    fn reflect(
        &mut self,
        rti: &RtiAmbassador,
        object: ObjectInstanceHandle,
        values: &AttributeHandleValueMap,
        tag: &[u8],
        federate: &FederateHandle,
        time: Option<String>,
    ) -> Option<Event> {
        let (name, class, class_name) = {
            let known = self.known_object(rti, &object)?;
            (known.name.clone(), known.class.clone(), known.class_name.clone())
        };
        let mut attributes = Vec::with_capacity(values.len());
        for (attribute, octets) in values {
            let attribute_name = self.attribute_name(rti, &class, attribute);
            let value = self.model.decode_attribute(&class_name, &attribute_name, octets);
            attributes.push((attribute_name, value));
        }
        let federate = self.federate_name(rti, federate);
        Some(Event::Reflect {
            object: name,
            class: class_name,
            attributes,
            federate,
            tag: tag.to_vec(),
            time,
        })
    }

    fn receive(
        &mut self,
        rti: &RtiAmbassador,
        class: InteractionClassHandle,
        values: &ParameterHandleValueMap,
        tag: &[u8],
        federate: &FederateHandle,
        time: Option<String>,
    ) -> Event {
        let class_name = match self.interaction_classes.get(&class) {
            Some(name) => name.clone(),
            None => match rti.get_interaction_class_name(&class) {
                Ok(name) => {
                    self.interaction_classes.insert(class.clone(), name.clone());
                    name
                }
                Err(error) => unnamed("interaction class", &class, &error),
            },
        };
        let mut parameters = Vec::with_capacity(values.len());
        for (parameter, octets) in values {
            let key = (class.clone(), parameter.clone());
            let parameter_name = match self.parameters.get(&key) {
                Some(name) => name.clone(),
                None => match rti.get_parameter_name(&class, parameter) {
                    Ok(name) => {
                        self.parameters.insert(key, name.clone());
                        name
                    }
                    Err(error) => unnamed("parameter", parameter, &error),
                },
            };
            let value = self.model.decode_parameter(&class_name, &parameter_name, octets);
            parameters.push((parameter_name, value));
        }
        let federate = self.federate_name(rti, federate);
        Event::Interaction { class: class_name, parameters, federate, tag: tag.to_vec(), time }
    }

    fn remove(
        &mut self,
        rti: &RtiAmbassador,
        object: &ObjectInstanceHandle,
        federate: &FederateHandle,
        time: Option<String>,
    ) -> Option<Event> {
        let known = self.objects.remove(object)?;
        let federate = self.federate_name(rti, federate);
        Some(Event::Remove { object: known.name, class: known.class_name, federate, time })
    }

    /// The instance as discovered; for an instance whose discovery this observer has not seen, what the
    /// RTI says about it now.
    fn known_object(&mut self, rti: &RtiAmbassador, object: &ObjectInstanceHandle) -> Option<&KnownObject> {
        if !self.objects.contains_key(object) {
            let name = rti.get_object_instance_name(object).ok()?;
            let class = rti.get_known_object_class_handle(object).ok()?;
            let class_name = self.object_class_name(rti, &class);
            self.objects.insert(object.clone(), KnownObject { name, class, class_name });
        }
        self.objects.get(object)
    }

    fn object_class_name(&mut self, rti: &RtiAmbassador, class: &ObjectClassHandle) -> String {
        if let Some(name) = self.object_classes.get(class) {
            return name.clone();
        }
        match rti.get_object_class_name(class) {
            Ok(name) => {
                self.object_classes.insert(class.clone(), name.clone());
                name
            }
            Err(error) => unnamed("object class", class, &error),
        }
    }

    fn attribute_name(
        &mut self,
        rti: &RtiAmbassador,
        class: &ObjectClassHandle,
        attribute: &AttributeHandle,
    ) -> String {
        let key = (class.clone(), attribute.clone());
        if let Some(name) = self.attributes.get(&key) {
            return name.clone();
        }
        match rti.get_attribute_name(class, attribute) {
            Ok(name) => {
                self.attributes.insert(key, name.clone());
                name
            }
            Err(error) => unnamed("attribute", attribute, &error),
        }
    }

    /// The name of a federate. A federate that has resigned in the meantime has none any more: its
    /// handle is shown instead.
    fn federate_name(&mut self, rti: &RtiAmbassador, federate: &FederateHandle) -> String {
        if let Some(name) = self.federates.get(federate) {
            return name.clone();
        }
        match rti.get_federate_name(federate) {
            Ok(name) => {
                self.federates.insert(federate.clone(), name.clone());
                name
            }
            Err(_) => format!("federate {federate}"),
        }
    }
}

/// Stands in for a name the RTI does not give.
fn unnamed(what: &str, handle: &dyn fmt::Display, error: &RtiError) -> String {
    format!("{what} {handle} ({})", error.kind)
}
