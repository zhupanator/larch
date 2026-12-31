## A bug of larch

**Consumer**: A reviewer CLI of a run under `/run-and-debug`.

**Contract**: Name each bug of larch that this call hit, beside the answer and never in it.

**When to load**: Added to a brief by `implement-epic brief` when a debugger runs the epic (#9915).

A debugger follows this run and repairs larch, the tool that called you. When something of this call itself was wrong (a staged file missing or not what this brief says, a form that can't be met, an instruction that led you astray), write one line for each, before the opening marker line of your answer:

`larch-bug: <what was wrong> | <the file or instruction> | <what you did instead>`

That line is published in the epic. Write into it only what larch controls: the file or instruction of this call, the rule it broke and a synthetic example. For all else, such as text, names or paths of the repository, and for a suspected security problem, write this form, which stays on this machine:

`larch-bug-private: <what was wrong> | <the file or instruction> | <what you did instead>`

Your saved answer and the round's files hold neither line, as long as both stand before the marker. Only what you hit in this call goes there, never a finding about the PRs, even when they change larch. With nothing to report, write no such line. Your answer's form stays as it is.
