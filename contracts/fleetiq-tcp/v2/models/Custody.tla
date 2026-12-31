----------------------------- MODULE Custody -----------------------------
EXTENDS Naturals, FiniteSets

CONSTANT SkipGap
VARIABLES scenario, accepted, quarantined, applied, disputed, released, cursor,
          flight, checked, attempted, uncertain, proof, wire, matched

\* One tenant, device, period and telemetry queue. A copy names exact bytes.
Copies == {"t800", "t801", "bad801", "changed", "otherBoot"}
Position(c) == IF c \in {"t801", "bad801"} THEN 801 ELSE 800
Boot(c) == IF c = "otherBoot" THEN 43 ELSE 42
Identity(c) == <<Boot(c), Position(c)>>
Scenarios == {"batch", "mixed", "changed", "priorBoot", "joint", "short", "duplicate"}
Journal == CASE scenario = "batch" -> {"t800", "t801"}
             [] scenario = "mixed" -> {"t800", "bad801"}
             [] scenario = "changed" -> {"changed"}
             [] scenario = "priorBoot" -> {"otherBoot"}
             [] scenario = "joint" -> {"t800", "otherBoot"}
             [] scenario = "short" -> {"t800", "bad801"}
             [] scenario = "duplicate" -> {"t800", "changed"}
Prior == IF scenario \in {"changed", "priorBoot"} THEN {"t800"} ELSE {}
Stored == accepted \cup quarantined
Pending == Journal \ released
Disk == <<accepted, quarantined, applied, disputed, released, cursor>>
Socket == <<flight, checked, attempted, uncertain, proof, wire, matched>>
vars == <<scenario, Disk, Socket>>

Init ==
    /\ scenario \in Scenarios
    /\ accepted = Prior /\ quarantined = {} /\ disputed = "none"
    /\ applied = [c \in Copies |-> IF c \in Prior THEN 1 ELSE 0]
    /\ released = {} /\ cursor = 800
    /\ flight = Journal /\ checked = FALSE /\ attempted = {} /\ uncertain = {} /\ proof = {}
    /\ wire = {} /\ matched = {}

BatchInit == Init /\ scenario = "batch"

Valid == /\ scenario # "short"
         /\ \A x, y \in flight : Identity(x) = Identity(y) => x = y
Collision(c) == \E x \in (Stored \cup flight) \ {c} : Position(x) = Position(c)
Reject(c) == c = "bad801" \/ Collision(c) \/ (disputed # "none" /\ Position(c) = 800)

Preflight ==
    /\ flight # {} /\ ~checked /\ Valid
    /\ checked' = TRUE
    \* Complete packet validation precedes durable registration of a joint dispute.
    /\ disputed' = IF \E c \in flight : Collision(c) /\ Stored = {}
                   THEN "joint" ELSE disputed
    /\ UNCHANGED <<scenario, accepted, quarantined, applied, released, cursor,
                   flight, attempted, uncertain, proof, wire, matched>>

\* An atomic transaction records the dispute with the first durable claim.
\* The second claim might only reach storage after a crash and isolated retry.
Commit(c, result) ==
    /\ checked /\ c \in flight \ attempted /\ c \notin Stored
    /\ attempted' = attempted \cup {c}
    /\ uncertain' = IF result = "confirmed" THEN uncertain ELSE uncertain \cup {c}
    /\ IF result = "rollback"
       THEN UNCHANGED <<accepted, quarantined, applied, disputed>>
       ELSE /\ disputed' = IF disputed = "none" /\ Collision(c) THEN "late" ELSE disputed
            /\ IF Reject(c)
               THEN /\ quarantined' = quarantined \cup {c}
                    /\ UNCHANGED <<accepted, applied>>
               ELSE /\ accepted' = accepted \cup {c}
                    /\ applied' = [applied EXCEPT ![c] = @ + 1]
                    /\ UNCHANGED quarantined
    /\ proof' = IF result = "confirmed" THEN proof \cup {c} ELSE proof
    /\ UNCHANGED <<scenario, released, cursor, flight, checked, wire, matched>>

Recover(c) ==
    /\ checked /\ c \in (flight \ attempted) \cap Stored
    /\ proof' = proof \cup {c}
    /\ attempted' = attempted \cup {c}
    /\ UNCHANGED <<scenario, Disk, checked, flight, uncertain, wire, matched>>

Send(c) ==
    /\ c \in proof \ matched /\ wire = {}
    /\ wire' = {c}
    /\ UNCHANGED <<scenario, Disk, flight, checked, attempted, uncertain, proof, matched>>

\* A lost reply or an unmatched digest never authorizes release.
Drop ==
    /\ wire # {} /\ wire' = {}
    /\ UNCHANGED <<scenario, Disk, flight, checked, attempted, uncertain, proof, matched>>

Match ==
    /\ wire # {} /\ wire \subseteq flight
    /\ matched' = matched \cup wire /\ wire' = {}
    /\ UNCHANGED <<scenario, Disk, flight, checked, attempted, uncertain, proof>>

Prefix(done) ==
    IF \E x \in Journal \ done : Position(x) = 800 THEN 800
    ELSE IF \E x \in done : Position(x) = 801 THEN 802 ELSE 801

Checkpoint(c) ==
    /\ c \in matched
    /\ released' = released \cup {c}
    /\ cursor' = IF SkipGap /\ Position(c) = 801 THEN 802 ELSE Prefix(released')
    /\ flight' = flight \ {c} /\ attempted' = attempted \ {c}
    /\ proof' = proof \ {c} /\ matched' = matched \ {c}
    /\ UNCHANGED <<scenario, accepted, quarantined, applied, disputed, checked, uncertain, wire>>

\* Enabled at every boundary, including before receipt and before checkpoint.
Crash ==
    /\ flight # {}
    /\ flight' = {} /\ checked' = FALSE /\ attempted' = {}
    /\ uncertain' = {} /\ proof' = {} /\ wire' = {} /\ matched' = {}
    /\ UNCHANGED <<scenario, Disk>>

Retry(c) ==
    /\ flight = {} /\ c \in Pending /\ scenario \notin {"short", "duplicate"}
    /\ flight' = {c} /\ checked' = FALSE
    /\ UNCHANGED <<scenario, Disk, attempted, uncertain, proof, wire, matched>>

Next ==
    \/ Preflight \/ Drop \/ Match \/ Crash
    \/ \E c \in Copies :
        \/ \E result \in {"confirmed", "unobserved", "rollback"} : Commit(c, result)
        \/ Recover(c) \/ Send(c) \/ Checkpoint(c) \/ Retry(c)
    \/ /\ flight = {} /\ (Pending = {} \/ scenario \in {"short", "duplicate"})
       /\ UNCHANGED vars

TypeOK ==
    /\ scenario \in Scenarios /\ disputed \in {"none", "late", "joint"} /\ checked \in BOOLEAN
    /\ Stored \subseteq Copies /\ released \subseteq Journal /\ cursor \in 800..802
    /\ applied \in [Copies -> 0..2] /\ flight \subseteq Pending
    /\ attempted \subseteq flight /\ Cardinality(wire) <= 1

PacketAtomicity == scenario \in {"short", "duplicate"} =>
    (~checked /\ Stored = {} /\ attempted = {} /\ released = {})
ProvenCustody ==
    /\ uncertain \subseteq attempted /\ proof \cap uncertain = {}
    /\ proof \subseteq (attempted \cap Stored)
    /\ (wire \cup matched) \subseteq proof
    /\ released \subseteq Stored
AtMostOnce == \A c \in Copies : applied[c] = (IF c \in accepted THEN 1 ELSE 0)
StableOutcomes ==
    /\ Prior \subseteq accepted /\ accepted \cap quarantined = {}
    /\ "bad801" \notin accepted
    /\ (disputed = "joint" => accepted = {})
    /\ (scenario = "joint" /\ checked /\ Cardinality(flight) = 2 => disputed = "joint")
    /\ (scenario = "joint" => Cardinality(accepted) <= 1)
    /\ (Prior # {} => accepted = Prior)
    /\ (Cardinality({c \in Stored : Position(c) = 800}) = 2 => disputed # "none")
NoSkippedCopy == \A c \in Pending : Position(c) >= cursor

\* Independent action checks for exact-copy preservation and handoff boundaries.
SafeStep ==
    /\ accepted \subseteq accepted' /\ quarantined \subseteq quarantined'
    /\ released \subseteq released' /\ cursor <= cursor'
    /\ (Stored' \ Stored) \subseteq (IF checked THEN flight ELSE {})
    /\ (released' \ released) \subseteq matched
    /\ (wire' \ wire) \subseteq proof
    /\ (matched' \ matched) \subseteq (wire \cap flight)
Safety == [][SafeStep]_vars
=============================================================================
