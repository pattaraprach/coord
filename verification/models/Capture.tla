----------------------------- MODULE Capture -----------------------------
EXTENDS Naturals, FiniteSets
CONSTANT Limit
Positions == 1..Limit
VARIABLES seen, pending, cursor, count

Init == /\ seen = {}
        /\ pending = {}
        /\ cursor = 0
        /\ count = 0

Prefix(s) == CHOOSE n \in 0..Limit : /\ 1..n \subseteq s
                                     /\ n + 1 \notin s

\* One committed requests::capture call, including an exact replay.
CaptureEvent(n) ==
    /\ seen' = seen \cup {n}
    /\ pending' = pending \cup {n}
    /\ cursor' = Prefix(seen')
    /\ count' = IF n \in seen THEN count ELSE count + 1

Next == \E n \in Positions : CaptureEvent(n)

TypeOK == /\ seen \subseteq Positions
          /\ pending \subseteq Positions
          /\ cursor \in 0..Limit
          /\ count \in 0..Limit
NoSkippedReceipt == /\ 1..cursor \subseteq seen
                    /\ cursor + 1 \notin seen
OneReceiptPerEvent == count = Cardinality(seen)
TriageRecorded == pending = seen
=============================================================================
