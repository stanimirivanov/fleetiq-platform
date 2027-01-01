--------------------------- MODULE Continuity ---------------------------
EXTENDS Naturals
CONSTANT Fence
VARIABLES profile, owner, handover, attempt, stage, declaration, boundary, ack, confirmed,
          route, stored, released, replay, work, turn, wait, stable

\* One registered device. Tokens denote immutable originals, not positions.
Old == {"event", "t800", "t801"}
Items == Old \cup {"new"}
Stuck == IF profile = "rotation" THEN {"event", "t800"} ELSE {}
Other(c) == IF c = "event" THEN "t800" ELSE "event"
Original(c) == IF c = "new" THEN "mqtt" ELSE "tcp"
Empty == [item |-> "none", epoch |-> 0, phase |-> "idle"]
NoAck == [boot |-> 0, epoch |-> 0]
Auth == <<owner, handover, attempt, stage>>
Period == <<declaration, boundary, ack, confirmed>>
Journal == <<route, stored, released, replay>>
Retry == <<turn, wait>>
vars == <<profile, Auth, Period, Journal, work, Retry, stable>>

Init ==
    /\ profile \in {"reset", "rotation"}
    /\ owner = 1 /\ handover = "initial" /\ attempt = 1 /\ stage = 1
    /\ declaration = 1 /\ confirmed = (profile = "rotation")
    /\ boundary = IF confirmed THEN 1 ELSE 0
    /\ ack = NoAck /\ route = "pending"
    /\ replay = "none"
    /\ stored = [c \in Items |-> "none"] /\ released = {}
    /\ work = Empty /\ turn = "event" /\ wait = 0 /\ stable = FALSE

\* A failed authentication is observable as a refusal without a handover.
Refuse ==
    /\ ~stable /\ handover = "initial" /\ handover' = "refused"
    /\ UNCHANGED <<profile, owner, attempt, stage, Period, Journal, work, Retry, stable>>

\* A displaced worker or delayed confirmation may still run. The old
\* command attempt and transient configuration stage have no successor.
Replace ==
    /\ handover' = "accepted"
    /\ ~stable /\ owner = 1 /\ owner' = 2 /\ attempt' = 0 /\ stage' = 0
    /\ UNCHANGED <<profile, Period, Journal, work, stable>>
    /\ IF work.item \in Stuck
       THEN /\ turn' = Other(work.item) /\ wait' = 2
       ELSE UNCHANGED Retry

\* A genuine second loss before assigning any EVENT item. Old confirmations
\* may arrive, but no surviving record is relabeled.
Supersede ==
    /\ ~stable /\ ~confirmed /\ route = "pending" /\ declaration = 1 /\ declaration' = 2
    /\ UNCHANGED <<profile, Auth, boundary, ack, confirmed, Journal, work, Retry, stable>>

Decide ==
    /\ ~confirmed /\ ack = NoAck
    /\ boundary' = declaration
    /\ ack' = [boot |-> declaration, epoch |-> owner]
    /\ UNCHANGED <<profile, Auth, declaration, confirmed, Journal, work, Retry, stable>>

MatchReset ==
    /\ ack # NoAck
    /\ confirmed' = (ack.epoch = owner /\ ack.boot = declaration)
    /\ ack' = NoAck
    /\ UNCHANGED <<profile, Auth, declaration, boundary, Journal, work, Retry, stable>>

\* Paired boundaries are fixed atomically, before admitting the new item.
Fix ==
    /\ route = "pending" /\ route' = "fixed"
    /\ UNCHANGED <<profile, Auth, Period, stored, released, replay, work, Retry, stable>>
Activate ==
    /\ route = "fixed" /\ Old \subseteq released /\ route' = "mqtt"
    /\ UNCHANGED <<profile, Auth, Period, stored, released, replay, work, Retry, stable>>

\* Reconcile a late exact retry or a second encoding after activation.
\* Coverage alone does not authorize a new disposition or a release.
Replay(via) ==
    /\ route = "mqtt" /\ replay = "none"
    /\ replay' = IF stored["t800"] = via THEN "prior" ELSE "conflict"
    /\ UNCHANGED <<profile, Auth, Period, route, stored, released, work, Retry, stable>>

Eligible(c) ==
    /\ c \notin released
    /\ (c = "event" => confirmed)
    /\ (c = "new" <=> route = "mqtt")
    /\ (c \in Stuck => wait = 0 /\ (c = turn \/ turn \in released))

Start(c) ==
    /\ work = Empty /\ Eligible(c)
    /\ work' = [item |-> c, epoch |-> owner, phase |-> "prepared"]
    /\ UNCHANGED <<profile, Auth, Period, Journal, Retry, stable>>

\* A proven retry returns the original outcome on its original transport.
Commit ==
    /\ work.phase = "prepared" /\ (~Fence \/ work.epoch = owner)
    /\ stored' = [stored EXCEPT ![work.item] =
          IF @ # "none" THEN @ ELSE IF route = "mqtt" THEN "mqtt" ELSE "tcp"]
    /\ work' = [work EXCEPT !.phase = "receipt"]
    /\ UNCHANGED <<profile, Auth, Period, route, released, replay, Retry, stable>>

Receive ==
    /\ work.phase = "receipt" /\ work.epoch = owner
    /\ released' = released \cup {work.item} /\ work' = Empty
    /\ turn' = IF work.item \in Stuck THEN Other(work.item) ELSE turn
    /\ UNCHANGED <<profile, Auth, Period, route, stored, replay, wait, stable>>

Retire ==
    /\ work # Empty /\ work.epoch # owner /\ work' = Empty
    /\ UNCHANGED <<profile, Auth, Period, Journal, Retry, stable>>

\* Two half-hour ticks represent the shared one-hour cooldown.
Tick ==
    /\ wait > 0 /\ wait' = wait - 1
    /\ UNCHANGED <<profile, Auth, Period, Journal, work, turn, stable>>

Fail ==
    /\ ~stable
    /\ work.epoch = owner /\ work.item \in Stuck
    /\ turn' = Other(work.item) /\ wait' = 2 /\ work' = Empty
    /\ UNCHANGED <<profile, Auth, Period, Journal, stable>>

Restart(known) ==
    /\ handover' = IF known THEN "known" ELSE "unknown"
    /\ ~stable /\ owner = 1 /\ owner' = 2 /\ attempt' = 0 /\ stage' = 0
    /\ ack' = NoAck /\ work' = Empty
    /\ turn' = IF work.item \in Stuck THEN Other(work.item) ELSE turn
    /\ wait' = IF work.item \in Stuck \/ (~known /\ wait > 0) THEN 2 ELSE wait
    /\ UNCHANGED <<profile, declaration, boundary, confirmed, Journal, stable>>

Drive ==
    \/ Decide \/ MatchReset \/ Fix \/ Activate \/ Tick \/ Retire
    \/ \E c \in Items : Start(c)
    \/ Commit \/ Receive

Stabilize == ~stable /\ stable' = TRUE /\ UNCHANGED <<profile, Auth, Period, Journal, work, Retry>>
Next ==
    \/ \E via \in {"tcp", "mqtt"} : Replay(via)
    \/ Drive \/ Refuse \/ Stabilize \/ Replace \/ Supersede \/ Fail
    \/ \E k \in BOOLEAN : Restart(k)
    \/ released = Items /\ UNCHANGED vars

TypeOK ==
    /\ owner \in 1..2 /\ declaration \in 1..2 /\ boundary \in 0..declaration
    /\ route \in {"pending", "fixed", "mqtt"} /\ wait \in 0..2
    /\ turn \in {"event", "t800"} /\ released \subseteq Items
    /\ stored \in [Items -> {"none", "tcp", "mqtt"}]
    /\ work = Empty \/ (work.item \in Items \ released /\ work.epoch \in 1..owner
                        /\ work.phase \in {"prepared", "receipt"})

Continuity ==
    /\ (owner = 2 => attempt = 0 /\ stage = 0)
    /\ (owner = 1 => attempt = 1 /\ stage = 1)
    /\ (handover \in {"initial", "refused"} <=> owner = 1)
    /\ (confirmed => boundary = declaration)
    /\ (work.phase = "receipt" => stored[work.item] = Original(work.item))
    /\ (ack # NoAck => ~confirmed /\ ack.boot = boundary /\ ack.epoch <= owner)
    /\ (~confirmed => stored["event"] = "none" /\ work.item # "event")
    /\ (replay # "none" => route = "mqtt" /\ stored["t800"] = "tcp")
    /\ (route = "mqtt" => Old \subseteq released)
    /\ (route # "mqtt" => stored["new"] = "none")
    /\ \A c \in Items :
        /\ (stored[c] # "none" => stored[c] = Original(c))
        /\ (c \in released => stored[c] # "none")

CurrentWorker ==
    (stored' # stored \/ released' # released \/
     (work.phase # "receipt" /\ work'.phase = "receipt")) => work.epoch = owner
SafeStep ==
    /\ boundary' >= boundary /\ released \subseteq released'
    /\ (confirmed => confirmed')
    /\ (replay' # replay => UNCHANGED <<stored, released, route>>)
    /\ (ack' # ack => UNCHANGED released)
    /\ (confirmed' /\ ~confirmed => ack.boot = declaration /\ ack.epoch = owner)
    /\ (released' # released => work.phase = "receipt" /\ released' \ released = {work.item})
    /\ (work = Empty /\ work'.item \in Stuck => wait = 0 /\ (work'.item = turn \/ turn \in released))
    /\ (handover' = "refused" /\ handover # "refused" =>
        UNCHANGED <<owner, attempt, stage, Period, Journal, work, Retry>>)
    /\ (owner' # owner => UNCHANGED <<Journal, declaration, boundary, confirmed>>)
    /\ (owner' # owner /\ work.item \notin Stuck =>
        /\ turn' = turn
        /\ wait' = IF handover' = "unknown" /\ wait > 0 THEN 2 ELSE wait)
    /\ (work.item \in Stuck /\ work.epoch = owner /\ released = released' /\
        (owner' # owner \/ work' = Empty) => turn' = Other(work.item) /\ wait' = 2)
    /\ (wait' < wait => Tick)
    /\ (route # "pending" => route' # "pending")
    /\ (route = "mqtt" => route' = "mqtt")
    /\ (work = Empty /\ work' # Empty => Eligible(work'.item))
    /\ \A c \in Items : stored[c] # "none" => stored'[c] = stored[c]
Safety == [][SafeStep]_vars
Fencing == [][CurrentWorker]_vars

\* Only the progress run assumes eventual stability and weakly fair service.
FairSpec == Init /\ [][Next]_vars /\ WF_vars(Stabilize) /\ WF_vars(Drive)
Progress == <>(released = Items)
=========================================================================
