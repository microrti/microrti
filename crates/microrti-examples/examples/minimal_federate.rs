//! A whole federate in about thirty lines of code: joins the chat room, says hello and prints what it hears for a while.
//! Usage: `cargo run -p microrti-examples --example minimal_federate [RTI address] [seconds]`
use std::time::{Duration, Instant};

use microrti_client::{
    Callback, CallbackFn, CallbackModel, FomModule, ParameterHandleValueMap, ResignAction,
};
use microrti_client::{
    RtiAmbassador, RtiConfiguration, RtiResult, decode_hla_unicode_string, encode_hla_unicode_string,
};

fn main() -> RtiResult<()> {
    let address = std::env::args().nth(1).unwrap_or_else(|| "tcp://localhost:15164".to_owned());
    let seconds = std::env::args().nth(2).and_then(|text| text.parse().ok()).unwrap_or(10.0);
    let (queue, callbacks) = std::sync::mpsc::channel();
    let federate_ambassador = CallbackFn::new(move |callback: Callback| queue.send(callback).or(Ok(())));
    let rti = RtiAmbassador::new();
    let configuration = RtiConfiguration::new().with_rti_address(address);
    rti.connect_with_configuration(federate_ambassador, CallbackModel::Evoked, &configuration)?;
    let _ =
        rti.create_federation_execution("Chat", &FomModule::content("Chat.xml", microrti_examples::CHAT_FOM));
    rti.join_federation_execution("minimal", "Chat")?;

    let communication = rti.get_interaction_class_handle("Communication")?;
    let sender = rti.get_parameter_handle(&communication, "Sender")?;
    let message = rti.get_parameter_handle(&communication, "Message")?;
    rti.publish_interaction_class(&communication)?;
    rti.subscribe_interaction_class(&communication)?;
    let hello = [(sender.clone(), "minimal"), (message.clone(), "hello from thirty lines of Rust")];
    let hello: ParameterHandleValueMap =
        hello.into_iter().map(|(k, v)| (k, encode_hla_unicode_string(v))).collect();
    rti.send_interaction(&communication, &hello, b"")?;

    let end = Instant::now() + Duration::from_secs_f64(seconds);
    while Instant::now() < end {
        rti.evoke_callback(Duration::from_millis(100))?;
        for callback in callbacks.try_iter() {
            if let Callback::ReceiveInteraction { parameter_values: said, .. } = callback {
                let text = |handle| said.get(handle).and_then(|value| decode_hla_unicode_string(value).ok());
                println!("<{}> {}", text(&sender).unwrap_or_default(), text(&message).unwrap_or_default());
            }
        }
    }
    rti.resign_federation_execution(ResignAction::NoAction)?;
    let _ = rti.destroy_federation_execution("Chat"); // refused while others are in the room: fine
    rti.disconnect()
}
