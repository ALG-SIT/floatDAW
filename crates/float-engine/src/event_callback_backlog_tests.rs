use super::*;
fn event(offset: u32, target: u128, value: f64) -> BlockEvent {
    BlockEvent {
        sample_offset: offset,
        event: RtEvent::SetPluginParam {
            instance: InstanceId::from_uuid(Uuid::from_u128(target)),
            parameter: RtPluginParameter::Vst3ParamId(0),
            value,
            write: AutomationWrite::Commit,
        },
    }
}
fn value(event: BlockEvent) -> f64 {
    match event.event {
        RtEvent::SetPluginParam { value, .. } => value,
        _ => panic!("plugin event"),
    }
}
#[test]
fn expired_fifo_and_overflow_keep_old_controls_before_callback_refill() {
    let (mut sender, mut receiver) = event_queue(2);
    sender.send(64, event(63, 1, 0.1)).unwrap();
    sender.send(64, event(63, 2, 0.2)).unwrap();
    sender.send(64, event(63, 3, 0.3)).unwrap();
    receiver.finish_callback();
    assert_eq!(receiver.peek().unwrap().sample_offset, 0);
    assert_eq!(value(receiver.pop().unwrap()), 0.1);
    sender.send(32, event(0, 4, 0.4)).unwrap();
    assert_eq!(value(receiver.pop().unwrap()), 0.2);
    assert_eq!(
        value(receiver.pop().unwrap()),
        0.3,
        "expired overflow precedes new FIFO refill at offset zero"
    );
    assert_eq!(value(receiver.pop().unwrap()), 0.4);
    assert!(sender.is_empty());
}
#[test]
fn new_overwrite_of_expired_mailbox_keeps_its_new_callback_offset() {
    let (mut sender, mut receiver) = event_queue(1);
    sender.send(64, event(63, 1, 0.1)).unwrap();
    sender.send(64, event(63, 2, 0.2)).unwrap();
    receiver.finish_callback();
    sender.send(32, event(31, 2, 0.3)).unwrap();
    assert_eq!(receiver.pop().unwrap(), event(0, 1, 0.1));
    assert_eq!(receiver.pop().unwrap(), event(31, 2, 0.3));
    assert!(sender.is_empty());
}
