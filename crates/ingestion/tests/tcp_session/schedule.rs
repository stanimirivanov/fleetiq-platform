//! Single synthetic device and one exact t800 copy. Only adapter decisions
//! and durable visibility are simulated. The receiver is the production type.
use super::*;
use std::collections::{BTreeMap, BTreeSet};

const SAVED: &str = include_str!("session.trace");

struct VirtualHost<'a> {
    session: Session,
    socket: NonZeroU64,
    tickets: BTreeMap<&'a str, Ticket>,
    durable: Option<Disposition>,
    closed: bool,
}

impl<'a> VirtualHost<'a> {
    fn dispatch(&mut self, at: u64, id: &'a str, action: &str) -> String {
        let (op, source) = action.split_once(':').unwrap_or((action, ""));
        let ticket = || self.tickets[source];
        let tenant = TenantId::new("bench").unwrap();
        let device = AssetId::new("device").unwrap();
        let original = RecordCopy::new(&tenant, &device, &T800[14..64]).unwrap();
        let event = match op {
            "connect" => {
                assert!(self.closed);
                self.socket = self.socket.checked_add(1).unwrap();
                self.session = Session::new(self.socket, Profile::Records);
                self.closed = false;
                Event::Wake
            }
            "hello" => Event::Bytes(HELLO),
            "prefix" => Event::Bytes(&HELLO[..5]),
            "suffix" => Event::Bytes(&HELLO[5..]),
            "authorize" => Event::Authorized(ticket(), Some(self.socket)),
            "written" => Event::Written(ticket()),
            "t800" => Event::Bytes(T800),
            "lost-confirmation" => {
                assert_eq!(self.session.packet(ticket()), Some(T800));
                assert!(self.durable.replace(proof()).is_none());
                Event::Stored(ticket(), Storage::Unknown)
            }
            "lookup" => {
                assert_eq!(self.session.packet(ticket()), Some(T800));
                Event::Stored(
                    ticket(),
                    Storage::Proven(original, self.durable.as_ref().unwrap()),
                )
            }
            "late" => Event::Stored(
                ticket(),
                Storage::Proven(original, self.durable.as_ref().unwrap()),
            ),
            "rollback" => Event::Stored(ticket(), Storage::Failed),
            "cancel" => Event::Cancel,
            "eof" => Event::Eof,
            "replace" => Event::Replaced,
            "wake" => Event::Wake,
            _ => panic!("unknown fixture action"),
        };
        let effects = self.session.step(at, event);
        let mut labels = Vec::new();
        for effect in effects {
            if let Some(t) = effect.ticket() {
                assert!(self.tickets.insert(id, t).is_none());
            }
            labels.push(match effect {
                Effect::Authorize(_) => "authorize".to_owned(),
                Effect::Reset(..) => panic!("unexpected reset"),
                Effect::Snapshot(_, owner) => format!("snapshot-{owner}"),
                Effect::Settle(_, owner, index) => format!("settle-{owner}-{index}"),
                Effect::Write(_, Some(owner), Reply::Welcome(true)) => format!("welcome-{owner}"),
                Effect::Write(
                    _,
                    Some(owner),
                    Reply::Receipt {
                        key,
                        quarantined: false,
                        ..
                    },
                ) => {
                    assert!(self.durable.is_some());
                    assert_eq!(self.session.owner(), Some(owner));
                    format!("accepted-{owner}-{}", key.sequence)
                }
                Effect::Cancel(t) => {
                    let (name, _) = self.tickets.iter().find(|(_, value)| **value == t).unwrap();
                    format!("cancel-{name}")
                }
                Effect::Close(reason) => {
                    self.closed = true;
                    format!("close-{reason:?}")
                }
                Effect::Write(..) => panic!("unexpected write"),
            });
        }
        let owner = self.session.owner().map_or(0, NonZeroU64::get);
        let deadline = self.session.deadline().unwrap_or(0);
        let capacity = self.session.capacity();
        let durable = u8::from(self.durable.is_some());
        let effects = if labels.is_empty() {
            "-".into()
        } else {
            labels.join(",")
        };
        format!("{owner} {capacity} {deadline} {durable} {effects}")
    }
}

fn replay<'a>(lines: impl Iterator<Item = &'a str>) -> String {
    let mut ids = BTreeSet::new();
    let mut steps = Vec::new();
    for line in lines {
        let mut fields = line.split_whitespace();
        let at = fields.next().unwrap().parse::<u64>().unwrap();
        let order = fields.next().unwrap().parse::<u32>().unwrap();
        let id = fields.next().unwrap();
        let action = fields.next().unwrap();
        assert!(id.is_ascii() && ids.insert(id));
        steps.push((at, order, id, action));
    }
    steps.sort_unstable();
    let mut host = VirtualHost {
        session: Session::new(NonZeroU64::MIN, Profile::Records),
        socket: NonZeroU64::MIN,
        tickets: BTreeMap::new(),
        durable: None,
        closed: false,
    };
    let mut trace = String::new();
    for (at, order, id, action) in steps {
        use std::fmt::Write;
        // Expiry is an explicit scheduled choice. Never skip a required wake.
        assert!(host.session.deadline().is_none_or(|due| at <= due));
        let state = host.dispatch(at, id, action);
        writeln!(trace, "{at} {order} {id} {action} | {state}").unwrap();
    }
    trace
}

#[test]
fn saved_schedule_matches_for_both_insertion_orders() {
    let actual = replay(SAVED.lines());
    println!("{actual}");
    assert_eq!(actual, SAVED);
    assert_eq!(replay(SAVED.lines().rev()), SAVED);
}
