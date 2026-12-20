# 008-records-and-polish / 003 — Accessibility, inline help, and localization readiness

**Source:** [06 § NFR-8 Usability and accessibility](../../agentic-crypto-trader/06-non-functional-requirements.md#nfr-8-usability-and-accessibility), [06 § NFR-9 Internationalization](../../agentic-crypto-trader/06-non-functional-requirements.md#nfr-9-internationalization), [03 § FR-9 Dashboard](../../agentic-crypto-trader/03-functional-requirements.md#fr-9-dashboard), [01 § 1. Primary persona: the Operator](../../agentic-crypto-trader/01-personas-and-jobs.md#1-primary-persona-the-operator), [10 — Glossary](../../agentic-crypto-trader/10-glossary.md#10--glossary)

**Prerequisites:** 008-records-and-polish/002-decision-record-search.

## Prompt

> The dashboard becomes comfortable for an Operator who is new to trading and works across devices and lighting: every term is explained where it appears, everything is usable by keyboard, and nothing relies on colour alone.
>
> Every trading term and every limit in the dashboard has inline help in plain language, drawn from the product's glossary. The dashboard meets widely recognized web accessibility guidelines at the intermediate conformance level: keyboard operability, sufficient contrast, text alternatives, and visible focus. Gain, loss, severity, and state are conveyed by text or symbol in addition to colour. The dashboard offers light and dark presentation. Version 1 ships in English, with all interface text separable from logic so further languages can be added without behaviour change. Numbers, dates, and times follow the Operator's locale; amounts always show their asset.
>
> Acceptance scenarios: when the Operator hovers or focuses "reward-to-risk", a plain-language definition appears; when the Operator navigates the approval controls with the keyboard only, every control is reachable with visible focus; when the dashboard is viewed in greyscale, gains and losses are still distinguishable by sign or symbol; when the Operator's locale uses a comma decimal separator, prices display with a comma.

## Scope boundary

No additional interface languages in version 1.
