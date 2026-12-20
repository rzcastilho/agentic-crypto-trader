# 006-remote-and-always-on / 002 — External heartbeat monitor

**Source:** [05 § INT-7 External heartbeat monitor](../../agentic-crypto-trader/05-integrations.md#int-7-external-heartbeat-monitor), [03 § FR-10 Alerts and notifications](../../agentic-crypto-trader/03-functional-requirements.md#fr-10-alerts-and-notifications), [06 § NFR-4 Reliability and availability](../../agentic-crypto-trader/06-non-functional-requirements.md#nfr-4-reliability-and-availability), [08 § EC-5 Data and connectivity](../../agentic-crypto-trader/08-edge-cases-and-error-handling.md#ec-5-data-and-connectivity)

**Prerequisites:** 006-remote-and-always-on/001-remote-access-gateway.

## Prompt

> A machine cannot report its own death. The Operator now learns within minutes when the always-on machine running live Instances goes silent — power cut, crash, lost network — through a monitor that does not depend on the machine.
>
> A machine running live Instances sends a periodic "alive" signal to an Operator-configured external monitor, carrying only a machine label and the count of live Instances, with no trading data. When signals stop for longer than a tolerance, 5 minutes by default, the external monitor notifies the Operator through a route independent of the machine. The dashboard shows heartbeat status. If the monitor is unreachable, the dashboard shows a warning and trading continues unaffected. The monitor is listed among the outside services the product sends data to, with what is sent.
>
> Acceptance scenarios: when two live Instances are running, each heartbeat carries the machine label and the number 2 and nothing else; when the monitor endpoint is unreachable, a warning appears in the dashboard and the next cycle runs on time; when no live Instance is running, no heartbeat is required.

## Scope boundary

The external monitor service itself is the Operator's choice; the product only emits the signal and shows its status.
