//! The two ends of every MOM interaction (11.3, 11.4.1, Tables 18 and 20).
//!
//! * In: [`Federation::receive_mom_interaction`] promotes what a federate sent to its predefined class
//!   (`parameters.rs`), hands it to its family and answers a fault with the one
//!   `HLAreportMOMexception`. The requests about the federation execution are served here.
//! * Out: [`Federation::send_mom_interaction`] is the one place that builds and routes an interaction
//!   the RTI sends.

use std::collections::BTreeMap;

use bytes::Bytes;
use microrti_encoding::fom::Value;
use microrti_fom::OrderType;
use microrti_proto as proto;
use microrti_proto::callback_request::CallbackRequest as Callback;

use crate::convert;
use crate::federation::Federation;
use crate::federation::delivery::MessageInfo;
use crate::handles::{FederateHandle, InteractionClassHandle, ParameterHandle, TransportationTypeHandle};
use crate::regions::SentRegions;

use super::exceptions::{report_mom_exception, report_mom_parameter_error};
use super::parameters::{Decoded, Fault, MODULE_INDICATOR, Received, UNICODE};
use super::{RTI_PRODUCER, adjust, federate_reports, mom_codec, service};

const FEDERATION_REQUEST: &str = "HLAinteractionRoot.HLAmanager.HLAfederation.HLArequest.";
const FEDERATION_REPORT: &str = "HLAinteractionRoot.HLAmanager.HLAfederation.HLAreport.";
const POINT_NAME: &str = "HLAsyncPointName";

/// One parameter of an interaction the RTI sends: its name, its MIM data type and its value.
pub(super) type ReportValue = (&'static str, &'static str, Value);

impl Federation {
    /// The RTI consumes supported MOM requests in receive order (11.4.1 g), even when the
    /// sender used the timestamped alternative. Ordinary federate subscribers still get their
    /// own delivery. A subclass is promoted and its extension parameters are ignored (11.3.1).
    ///
    /// An interaction the RTI cannot act on has no effect and is answered with `HLAreportMOMexception`
    /// about its sender, whatever its family (Tables 18 and 20).
    pub(crate) fn receive_mom_interaction(
        &mut self,
        sender: FederateHandle,
        sent: InteractionClassHandle,
        values: &BTreeMap<ParameterHandle, Bytes>,
    ) {
        let Some(received) = Received::new(self, sent, values) else { return };
        // HLAfederate objects: the federate an HLAmanager.HLAfederate interaction names is compared.
        self.mom_federate_addressed(self.mom_interaction_subject(&received));
        // One line per family of MOM interactions the RTI acts on (11.3 a, b, d).
        let class = received.class();
        let outcome = if adjust::handles(class) {
            adjust::receive(self, &received)
        } else if class.starts_with(service::FAMILY) {
            service::receive(self, sender, &received)
        } else if class.starts_with(federate_reports::FEDERATE_REQUEST) {
            federate_reports::receive(self, &received)
        } else if class.starts_with(FEDERATION_REQUEST) {
            self.federation_request(&received)
        } else {
            // Neither sent nor received by the RTI (11.3.1 c).
            Ok(())
        };
        match outcome {
            Ok(()) => {}
            Err(Fault::Parameter(text)) => report_mom_parameter_error(self, sender, class, &text),
            Err(Fault::Refused(text)) => report_mom_exception(self, sender, class, &text),
        }
    }

    /// The requests about the federation execution (Table 18).
    fn federation_request(&mut self, received: &Received) -> Decoded<()> {
        match received.leaf(FEDERATION_REQUEST) {
            Some("HLArequestSynchronizationPoints") => {
                let labels = Value::array(self.coordination.sync_points().labels().map(Value::string));
                let values = vec![("HLAsyncPoints", "HLAsyncPointList", labels)];
                self.send_federation_report("HLAreportSynchronizationPoints", values);
            }
            Some("HLArequestSynchronizationPointStatus") => {
                let label = received.text(POINT_NAME)?;
                self.report_synchronization_point_status(label);
            }
            Some("HLArequestFOMmoduleData") => {
                let number = received.module_indicator()?;
                let xml = self.mom_module_data(self.fdd().contributing_module_designators(), number)?;
                let values = vec![
                    (MODULE_INDICATOR, "HLAindex", Value::integer(number)),
                    ("HLAFOMmoduleData", UNICODE, Value::string(xml)),
                ];
                self.send_federation_report("HLAreportFOMmoduleData", values);
            }
            // Annex G uses lowercase `data` in the case-sensitive MIM designators.
            Some("HLArequestMIMdata") => {
                let mim = self.fdd().mim().map(|module| module.xml_text());
                let Some(Ok(mim)) = mim else {
                    return Err(Fault::Refused("the MIM cannot be written as XML".into()));
                };
                let values = vec![("HLAMIMdata", UNICODE, Value::string(mim))];
                self.send_federation_report("HLAreportMIMdata", values);
            }
            // Not a predefined request class: the RTI ignores it (11.3.1 c).
            _ => {}
        }
        Ok(())
    }

    fn report_synchronization_point_status(&mut self, label: String) {
        let status = self.coordination.sync_points().status(&label).unwrap_or_default();
        let members = Value::array(status.into_iter().map(|(handle, status)| {
            Value::record([
                ("HLAfederate", Value::handle(handle.encode().to_vec())),
                ("HLAfederateSyncStatus", Value::enumerator_value(status.mom_value())),
            ])
        }));
        let values = vec![
            (POINT_NAME, UNICODE, Value::string(label)),
            ("HLAsyncPointFederates", "HLAsyncPointFederateList", members),
        ];
        self.send_federation_report("HLAreportSynchronizationPointStatus", values);
    }

    /// Sends one interaction of the class `HLAmanager.HLAfederation.HLAreport.<report>`, with the
    /// default region.
    fn send_federation_report(&mut self, report: &str, values: Vec<ReportValue>) {
        self.send_mom_interaction(&format!("{FEDERATION_REPORT}{report}"), None, values);
    }

    /// The one way the RTI sends a MOM interaction: the class by its fully qualified name, the
    /// parameters each encoded with its MIM data type, in receive order, without timestamp or tag
    /// (11.4.1 g), to the federates whose subscription the regions of the interaction reach. `regions`
    /// is `None` for the default region (the reports about the federation execution).
    ///
    /// Identifiers are resolved in the FDD of the federation execution, encodings come from the
    /// standard MIM. Nothing is sent when the FDD lacks the class or a parameter, or when a value does
    /// not fit its data type.
    pub(super) fn send_mom_interaction(
        &mut self,
        class_name: &str,
        regions: Option<SentRegions>,
        values: Vec<ReportValue>,
    ) {
        let fdd = self.fdd();
        let Some(class) = fdd.interaction_class_by_name(class_name) else { return };
        let Some(definition) = fdd.interaction_class(class) else { return };
        let transportation: TransportationTypeHandle = definition.transportation.into();
        let mut encoded = BTreeMap::new();
        for (name, data_type, value) in values {
            let Some(parameter) = fdd.parameter_by_name(class, name) else { return };
            let Ok(value) = mom_codec().encode(data_type, &value) else { return };
            encoded.insert(ParameterHandle::from(parameter), Bytes::from(value));
        }
        let class = InteractionClassHandle::from(class);
        let sent = regions.unwrap_or_else(|| self.sent_regions_of_interaction(class, None));
        // With the Delay Subscription Evaluation switch enabled (8.1.8; 11.4.1 makes no exception for
        // the RTI), every joined federate gets a candidate and its subscriptions are evaluated when the
        // message is eligible for delivery, as for an interaction a federate sends (`route_interaction`).
        let defer = self.switches.delay_subscription_evaluation;
        let mut recipients = Vec::new();
        for federate in self.federates() {
            if !defer {
                let Some(received) = self.candidate_received_class(federate, class) else { continue };
                if !self.ddm_sent_interaction_reaches(&sent, federate, received) {
                    continue;
                }
            }
            let conveyed = federate.switches.convey_region_designator_sets.then(|| sent.conveyed()).flatten();
            recipients.push((federate.handle(), conveyed));
        }
        let info = MessageInfo {
            sender: None,
            timestamp: None,
            preferred_order: OrderType::Receive,
            sent_order: OrderType::Receive,
            retraction: None,
        };
        for (recipient, conveyed) in recipients {
            // As for an interaction a federate sends, the message carries the sent class and all its
            // parameters: the received class is decided when it is delivered (6.1.7, 8.1.8,
            // `TimeHooks::prepare_delivery`), which for a federate that queues receive-order messages
            // is later than now.
            let parameters = encoded.iter().map(|(parameter, value)| (*parameter, value.clone()));
            let callback = Callback::ReceiveInteraction(proto::ReceiveInteraction {
                interaction_class: Some(class.to_proto()),
                parameter_values: Some(convert::encode_parameter_values(parameters)),
                user_supplied_tag: Bytes::new(),
                transportation_type: Some(transportation.to_proto()),
                producing_federate: Some(RTI_PRODUCER.to_proto()),
                optional_sent_regions: conveyed,
            });
            self.deliver_with_regions(recipient, callback, info, &sent);
        }
    }
}
