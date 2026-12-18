//! Radios through the running gateway: transmitters, receivers and signals, both ways.

use microrti_dis_gateway::dis::mapping::stream_tag;
use microrti_dis_gateway::dis::pdu::{Body, ModulationType, RadioType, Receiver, Signal, Transmitter};
use microrti_dis_gateway::dis::wire::{EntityId, Vec3f32, Vec3f64};
use microrti_dis_gateway::rpr::datatypes::{AudioData, EntityIdentifier, LengthlessOctets, RfModulationType};
use microrti_dis_gateway::rpr::encoding::RtiObjectId;
use microrti_dis_gateway::rpr::radio::{
    BinarySignal, RadioSignal, ReceiverAttributes, TransmitterAttributes,
};
use microrti_dis_gateway::rpr::{InteractionClass, ObjectClass, attr};

use crate::common::Harness;

fn transmitter(entity: EntityId) -> Transmitter {
    Transmitter {
        entity_id: entity,
        radio_number: 1,
        radio_type: RadioType {
            kind: 7,
            domain: 1,
            country: 225,
            category: 1,
            nomenclature_version: 1,
            nomenclature: 3,
        },
        transmit_state: 2,
        input_source: 1,
        antenna_location: Vec3f64::new(4_006_740.0, -3_362_050.0, 3_637_870.0),
        relative_antenna_location: Vec3f32::new(0.0, 0.0, -3.0),
        antenna_pattern_type: 0,
        frequency: 30_025_000,
        bandwidth: 25_000.0,
        power: 40.0,
        modulation: ModulationType { spread_spectrum: 0, major: 3, detail: 2, radio_system: 1 },
        crypto_system: 0,
        crypto_key: 0,
        modulation_parameters: Vec::new(),
        antenna_pattern: Vec::new(),
        variable_parameters: Vec::new(),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_dis_radio_net_reaches_the_federation() {
    let harness = Harness::start(|_| {}).await;
    let federate = harness.federate();
    let talker = EntityId::new(2, 3, 4);
    harness.send(&Body::Transmitter(transmitter(talker)), 7).await;
    let (object, class) = federate.discovered("dis.2.3.4.tx1").expect("the transmitter is in the federation");
    assert_eq!(class, ObjectClass::RadioTransmitter);
    let values = federate.reflected_with(&object, class, attr::FREQUENCY).expect("its values");
    let (attributes, issues) = TransmitterAttributes::decode(&values);
    assert!(issues.is_empty());
    assert_eq!(attributes.frequency, Some(30_025_000));
    assert_eq!(attributes.status, Some(2));
    assert_eq!(attributes.stream_tag, Some(stream_tag(talker, 1)));
    assert_eq!(attributes.host_entity, Some(EntityIdentifier { site: 2, application: 3, number: 4 }));

    let audio: Vec<u8> = (0..160).collect();
    let signal = Signal {
        entity_id: talker,
        radio_number: 1,
        encoding_scheme: 1,
        tdl_type: 0,
        sample_rate: 8000,
        data_length: 160 * 8,
        samples: 160,
        data: audio.clone(),
    };
    harness.send(&Body::Signal(signal), 7).await;
    let values = federate.received(InteractionClass::EncodedAudioRadioSignal).expect("encoded audio");
    let Some((RadioSignal::EncodedAudio(data), issues)) =
        RadioSignal::decode(InteractionClass::EncodedAudioRadioSignal, &values)
    else {
        panic!("not audio")
    };
    assert!(issues.is_empty());
    assert_eq!(data.stream_tag, stream_tag(talker, 1), "tied to its transmitter");
    assert_eq!(data.data.0, audio);
    assert_eq!(data.sample_rate, 8000);

    let receiver = Receiver {
        entity_id: EntityId::new(2, 3, 5),
        radio_number: 1,
        receiver_state: 2,
        received_power: -60.0,
        transmitter_entity_id: talker,
        transmitter_radio_number: 1,
    };
    harness.send(&Body::Receiver(receiver), 6).await;
    let (object, class) = federate.discovered("dis.2.3.5.rx1").expect("the receiver is in the federation");
    let values =
        federate.reflected_with(&object, class, attr::RECEIVED_TRANSMITTER_IDENTIFIER).expect("its values");
    let (attributes, _) = ReceiverAttributes::decode(&values);
    assert_eq!(attributes.transmitter, Some(RtiObjectId::new("dis.2.3.4.tx1")));
    harness.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_federation_radio_reaches_dis() {
    let harness = Harness::start(|_| {}).await;
    let federate = harness.federate();
    let radio = TransmitterAttributes {
        host_entity: Some(EntityIdentifier { site: 5, application: 6, number: 7 }),
        host_object: Some(RtiObjectId::default()),
        radio_index: Some(2),
        frequency: Some(121_500_000),
        status: Some(2),
        modulation: Some(RfModulationType { major: 1, detail: 2 }),
        stream_tag: Some(0xABCD),
        power: Some(30.0),
        ..TransmitterAttributes::default()
    };
    let object = federate.register(ObjectClass::RadioTransmitter, &radio.encode());
    let name = federate.name(&object);
    let (pdu, _) =
        harness.receive(|pdu, _| matches!(pdu.body, Body::Transmitter(_))).await.expect("a Transmitter PDU");
    let Body::Transmitter(sent) = pdu.body else { unreachable!() };
    assert_eq!(sent.entity_id, EntityId::new(5, 6, 7));
    assert_eq!(sent.radio_number, 2);
    assert_eq!(sent.frequency, 121_500_000);
    assert_eq!(sent.modulation.major, 1);

    let audio = AudioData {
        stream_tag: 0xABCD,
        encoding_type: 4,
        sample_rate: 16_000,
        data_length: 32,
        sample_count: 2,
        data: LengthlessOctets(vec![1, 2, 3, 4]),
    };
    federate.send(InteractionClass::EncodedAudioRadioSignal, &RadioSignal::EncodedAudio(audio).encode());
    let (pdu, _) = harness.receive(|pdu, _| matches!(pdu.body, Body::Signal(_))).await.expect("a Signal PDU");
    let Body::Signal(sent) = pdu.body else { unreachable!() };
    assert_eq!((sent.entity_id, sent.radio_number), (EntityId::new(5, 6, 7), 2), "found by its stream tag");
    assert_eq!(sent.encoding_scheme, 4);
    assert_eq!(sent.data, [1, 2, 3, 4]);

    let binary = BinarySignal {
        transmitter: RtiObjectId::new(&name),
        data_rate: 9600,
        data_length: 16,
        data: vec![0xFE, 0xED],
        tdl_type: 4,
        tdl_message_count: 1,
    };
    federate.send(InteractionClass::RawBinaryRadioSignal, &RadioSignal::RawBinary(binary).encode());
    let (pdu, _) = harness
        .receive(|pdu, _| matches!(&pdu.body, Body::Signal(s) if s.encoding_scheme >> 14 == 1))
        .await
        .expect("a raw binary Signal PDU");
    let Body::Signal(sent) = pdu.body else { unreachable!() };
    assert_eq!((sent.entity_id, sent.radio_number), (EntityId::new(5, 6, 7), 2), "found by its object name");
    assert_eq!(sent.data, [0xFE, 0xED]);
    assert_eq!(sent.tdl_type, 4);

    federate.rti.delete_object_instance(&object, b"").expect("delete");
    let (pdu, _) = harness
        .receive(|pdu, _| matches!(&pdu.body, Body::Transmitter(t) if t.transmit_state == 0))
        .await
        .expect("the transmitter goes off when removed");
    assert!(matches!(pdu.body, Body::Transmitter(_)));
    let stats = harness.stop().await;
    assert_eq!(stats.pdus_out.get(&26), Some(&2));
}
