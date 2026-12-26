---
cairn: log
change: a-source-ended-is-followed-by-a-round
landed: 2026-12-26
---

# A source ended is followed by a round

The audit before the merge cut the push stream of a watch (a laptop asleep, a proxy closing it): the next stream opened without a reading, so a message that came in between was told at the next change, or never. The watches of Carillon 1.0.0 missed it too. A server ending every stream at once was asked again without a pause, thousands of times a second.

The pause starts at the 2 seconds io-pim leaves between two openings and stays under the interval of the ping, 30 seconds by default: a message waits no longer than under a silent source.

Capabilities touched: pim.
