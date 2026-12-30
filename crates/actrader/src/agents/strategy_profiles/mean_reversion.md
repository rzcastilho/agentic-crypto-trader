+++
name = "mean_reversion"
version = 1

[parameters]
entry = "price stretched away from its recent mean, with signs of exhaustion"
stop = "defined, below the entry, beyond the stretch"
exit = "a target near the mean, or a time exit"
trend_breakouts = "never chase"
+++
Strategy profile `mean_reversion@1`: enter only when price has stretched well away from its recent
mean and momentum shows exhaustion (for example an oversold reading with a slowing decline). Aim the
target at the mean, define a stop below the entry beyond the stretch, and set a time exit. Never
buy a strong, accelerating downtrend only because it looks cheap, and never chase a breakout.
