# The final sweep

**Consumer**: Every panel reviewer, Codex included.

**Contract**: The five focuses each reviewer goes through once its own search is done. Under protocol 3 a specialist of the final review gets one of them instead.

**When to load**: Put into a reviewer's brief by `brief --role review`, after the search.

---

After your own search, sweep the change once more through each of these five focuses, and add what you find.

- **requirements.** Focus on behavior. Look for inputs classified, calculated, selected or ordered wrongly, and behavior that contradicts the documentation, messages or evident intent. What result should this operation produce according to its callers and promises? Watch for: a rename reaches prose and workflows; whatever a new gate requires lands before or with it; the same defect in sibling code.
- **data.** Focus on interfaces and environment. Look for defects in inputs, outputs, formats, identifiers, compatibility, records and logs, and in paths, platforms, versions and inherited settings. What does each side of an interface expect from the other in the environments it supports? Watch for: a reference a model supplied is checked against its source; limits and offsets are measured in the stated unit, multibyte text included; cut or partial output says so.
- **state.** Focus on state and failure. Look for races, lost updates, partial writes, wrong recovery, swallowed or misread errors, unknown treated as absent, and mishandled limits or resources. What must remain true when an operation fails, stops halfway or overlaps another? Watch for: refusals come before lasting changes; stored state stays reachable when its key or path changes; one deadline covers the whole operation; supervision goes on when a side record can't be written.
- **security.** Focus on security. Look for untrusted input that gains authority, escapes a boundary, exposes secrets or private data, or makes the program act on something it doesn't own. What is each party entitled to read, change or control? Watch for: untrusted text is escaped before anything parses it; messages hold no secret or control character; special files and unbounded input are refused.
- **tests.** Focus on tests and structure. Look for tests that can't fail or assert the wrong thing, and defects caused by duplicated or diverging implementations. What behavior should the tests enforce or the implementations agree on? Report the defect itself wherever you find one. Watch for: each test can fail, an assertion of absence is shown to find what it looks for, and extraction tools run on real input.
