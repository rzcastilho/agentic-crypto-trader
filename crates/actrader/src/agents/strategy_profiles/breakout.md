+++
name = "breakout"
version = 1

[parameters]
entry = "a close beyond a well-tested range boundary, with rising volume"
stop = "defined, back inside the range"
exit = "a target a range-height away, or a time exit"
failed_breakouts = "stand aside"
+++
Strategy profile `breakout@1`: enter when price closes beyond a well-tested range boundary (a clear
resistance level) with rising volume. Define the stop back inside the range, aim the target about a
range-height beyond the breakout, and set a time exit. Stand aside when the move has no volume
behind it or has already failed once; never buy in the middle of a range.
