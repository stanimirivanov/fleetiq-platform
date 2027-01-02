----------------------------- MODULE Commands -----------------------------
EXTENDS Naturals, Sequences
CONSTANT Fault

\* One device, CAN0 slot 1, one immutable request per approval.
\* Journal position is the permanently allocated counter (base 699).
VARIABLES journal, consumed, phase, op, socket, stage, active, key,
          unknown, observed, approved, crashAt
vars == <<journal, consumed, phase, op, socket, stage, active, key,
          unknown, observed, approved, crashAt>>
id == 699 + Len(journal)
attempt == journal[Len(journal)]
binding == <<op, socket, IF op = "apply" THEN stage ELSE 0>>
pending == phase \in {"allocated", "signed", "sent", "reserved", "effect"}
possible == phase \in {"sent", "reserved", "effect"}
disruptive == op \in {"apply", "reboot"}

Init ==
    /\ journal = <<>> /\ consumed = 699
    /\ phase = "ready" /\ op \in {"stage", "reboot"}
    /\ socket = 1 /\ stage = 0 /\ active = 18 /\ key = 0
    /\ unknown = {} /\ observed = 0 /\ approved = TRUE /\ crashAt = ""

Sign ==
    /\ phase = "allocated" /\ phase' = "signed"
    /\ UNCHANGED <<journal, consumed, op, socket, stage, active, key,
                   unknown, observed, approved, crashAt>>

Allocate ==
    /\ phase = "ready" /\ id < 704
    /\ approved \/ op = "get"
    /\ op # "apply" \/ stage # 0
    /\ journal' = Append(journal, binding)
    /\ phase' = "allocated"
    /\ UNCHANGED <<consumed, op, socket, stage, active, key,
                   unknown, observed, approved, crashAt>>

\* Only the current authenticated owner can transmit the signed tuple.
Dispatch ==
    /\ phase = "signed" /\ phase' = "sent"
    /\ UNCHANGED <<journal, consumed, op, socket, stage, active, key,
                   unknown, observed, approved, crashAt>>
    /\ attempt = binding

\* Confirm the peer's durable counter before execution. Consume APPLY's
\* temporary prefix once, retaining its identity in the signed attempt.
Reserve ==
    /\ phase = "sent" /\ id > consumed /\ attempt = binding
    /\ op # "apply" \/ (stage # 0 /\ active = 18)
    /\ consumed' = id /\ phase' = "reserved"
    /\ stage' = IF op = "apply" THEN 0 ELSE stage
    /\ UNCHANGED <<journal, op, socket, active, key, unknown, observed, approved, crashAt>>

Execute ==
    /\ phase = "reserved"
    /\ op # "apply" \/ active = 18
    /\ op # "get" \/ key = active
    /\ active' = IF op = "apply" THEN 19 ELSE active
    /\ stage' = IF op = "stage" THEN id ELSE stage
    /\ phase' = "effect"
    /\ UNCHANGED <<journal, consumed, op, socket, key, unknown, observed, approved, crashAt>>

\* A matching stage byte count permits APPLY. A GET confirms state only.
Result ==
    /\ phase = "effect" /\ attempt[1] = op /\ attempt[2] = socket
    /\ phase' = CASE op = "stage" -> "ready"
                  [] op = "get" -> "observed"
                  [] OTHER -> "confirmed"
    /\ op' = IF op = "stage" THEN "apply" ELSE op
    /\ observed' = IF op = "get" THEN key ELSE observed
    /\ UNCHANGED <<journal, consumed, socket, stage, active, key, unknown, approved, crashAt>>

\* Expiry, revocation, untrusted counter history or a failed check stops
\* new execution. A possible disruptive effect must stay unresolved.
Stop ==
    /\ phase \in {"ready", "allocated", "signed", "sent", "reserved"}
    /\ phase' = "blocked" /\ approved' = FALSE /\ stage' = 0
    /\ observed' = IF possible /\ disruptive THEN 0 ELSE observed
    /\ unknown' = IF possible /\ disruptive THEN unknown \cup {id} ELSE unknown
    /\ UNCHANGED <<journal, consumed, op, socket, active, key, crashAt>>

\* A local edit concurrent with APPLY invalidates its expected reference.
Edit ==
    /\ op = "apply" /\ phase \in {"sent", "reserved"} /\ active = 18
    /\ active' = 23
    /\ UNCHANGED <<journal, consumed, phase, op, socket, stage, key,
                   unknown, observed, approved, crashAt>>

Disconnect(crash) ==
    /\ IF crash THEN crashAt = "" ELSE possible
    /\ crashAt' = IF crash THEN phase ELSE crashAt
    /\ socket' = socket + 1
    /\ stage' = IF Fault = "inherit" THEN stage ELSE 0
    /\ approved' = FALSE
    /\ observed' = IF possible /\ disruptive THEN 0 ELSE observed
    /\ unknown' = IF possible /\ disruptive THEN unknown \cup {id} ELSE unknown
    /\ phase' = CASE possible /\ disruptive -> "unknown"
                  [] pending \/ phase = "ready" -> "blocked"
                  [] OTHER -> phase
    /\ UNCHANGED <<journal, consumed, op, active, key>>

Metadata ==
    /\ phase = "unknown" /\ op = "apply" /\ id < 704
    /\ key' = active /\ op' = "get" /\ phase' = "ready"
    /\ UNCHANGED <<journal, consumed, socket, stage, active, unknown,
                   observed, approved, crashAt>>

Reapprove ==
    /\ phase = "observed" /\ id < 703 /\ observed = 18 /\ active = observed
    /\ op' = "stage" /\ approved' = TRUE /\ phase' = "ready"
    /\ UNCHANGED <<journal, consumed, socket, stage, active, key,
                   unknown, observed, crashAt>>

BlindRetry ==
    /\ Fault = "retry" /\ phase = "unknown"
    /\ phase' = "ready" /\ approved' = TRUE
    /\ UNCHANGED <<journal, consumed, op, socket, stage, active, key,
                   unknown, observed, crashAt>>

Next == Allocate \/ Sign \/ Dispatch \/ Reserve
        \/ Execute \/ Result \/ Stop \/ Edit \/ Disconnect(TRUE)
        \/ Disconnect(FALSE) \/ Metadata \/ Reapprove \/ BlindRetry
        \/ (phase \in {"observed", "confirmed", "blocked", "unknown"} /\ UNCHANGED vars)

Counter ==
    /\ 699 <= consumed /\ consumed <= id /\ id <= 704
    /\ phase \in {"reserved", "effect", "confirmed"} => consumed = id
    /\ phase \in {"allocated", "signed", "sent"} => consumed < id
LocalStage ==
    /\ stage # 0 => journal[stage - 699] = <<"stage", socket, 0>>
    /\ (op = "apply" /\ pending) =>
        LET prefix == attempt[3] IN
          /\ prefix < id /\ prefix > 699
          /\ journal[prefix - 699] = <<"stage", socket, 0>>
NoBlindRetry ==
    /\ unknown # {} /\ approved => observed = 18 /\ op \in {"stage", "apply"}
    /\ unknown # {} /\ phase = "confirmed" => id \notin unknown
    /\ observed # 0 => unknown # {} /\ observed = key
    /\ pending => attempt[1] = op /\ attempt[2] = socket
    /\ pending /\ op # "get" => approved
Preserve == [][journal = SubSeq(journal', 1, Len(journal))
               /\ consumed' >= consumed /\ unknown \subseteq unknown'
               /\ (phase' = "sent" /\ phase # "sent" => phase = "signed")
               /\ (phase' = "effect" => phase = "reserved" /\ consumed = id)
               /\ (phase' = "confirmed" /\ phase # "confirmed" => phase = "effect")
               /\ (active' = 19 /\ active # 19 =>
                   phase = "reserved" /\ op = "apply" /\ consumed = id /\ active = 18)]_vars
=============================================================================
