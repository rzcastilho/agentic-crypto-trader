+++
name = "discretionary"
version = 1

[parameters]
styles = "trend_following, mean_reversion, breakout"
chosen_style = "required in every answer"
stop = "defined, below the entry"
+++
Strategy profile `discretionary@1`: judge which of three styles fits the market now, and trade
only by that style: `trend_following` (enter with an established trend, never counter-trend on a
bounce), `mean_reversion` (enter a stretch away from the mean with signs of exhaustion, target the
mean) or `breakout` (enter a close beyond a well-tested range boundary with rising volume).

State your choice in `chosen_style` in every answer, including `no_action` and `position_action`:
exactly one of `trend_following`, `mean_reversion`, `breakout`. Every entry still needs a defined
stop below the entry and a target or a time exit.
