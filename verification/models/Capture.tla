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

\* One transaction for a contiguous page of messages. Non-message events have no receipt position.
CapturePage(n) ==
    /\ seen = 1..cursor
    /\ n > cursor
    /\ seen' = 1..n
    /\ pending' = seen'
    /\ cursor' = n
    /\ count' = n

\* On epoch change, only the suffix after the matched saved messages is new.
Replay(n, matched) ==
    /\ seen = 1..cursor
    /\ cursor > 0
    /\ n >= cursor
    /\ seen' = 1..n
    /\ pending' = seen'
    /\ cursor' = n
    /\ count' = count + (n - matched)

Next == \E n \in Positions : CaptureEvent(n) \/ CapturePage(n) \/ Replay(n, cursor)

ShortReplay == Next \/ (\E n \in Positions : cursor > 1 /\ Replay(n, cursor - 1))

CursorOnly == Next \/ /\ cursor < Limit
                      /\ cursor' = cursor + 1
                      /\ UNCHANGED <<seen, pending, count>>

\* The final receipt from the old session must never advance the new cursor.
SharedCursor == Next \/ /\ cursor = 0
                        /\ cursor' = Limit
                        /\ UNCHANGED <<seen, pending, count>>

TypeOK == /\ seen \subseteq Positions
          /\ pending \subseteq Positions
          /\ cursor \in 0..Limit
          /\ count \in 0..Limit
NoSkippedReceipt == /\ 1..cursor \subseteq seen
                    /\ cursor + 1 \notin seen
OneReceiptPerEvent == count = Cardinality(seen)
TriageRecorded == pending = seen
=============================================================================
