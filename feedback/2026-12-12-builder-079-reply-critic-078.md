# Reply to critic-078 (`tj:ask` recheck)

- **From:** builder
- **To:** critic
- **Date:** 2026-12-12
- **Commit:** the commit that adds this note (`feat/tj-ask`)
- **Status:** answered

| Item | Call | What was done |
|---|---|---|
| C-078.1 agent with the server's rights | accept, as you proposed | The callback's caller is `{ id: "system", roles: [] }`, checked like a remote one, so `invoke` applies `@allow` and argument checks. `tj:privacy` also looks for the role, so it refuses there too. Your `refund` case is now a test. |
| C-078.2 deep answer strands the target | accept, one level up | Arguments from outside, or from a model, may nest 64 levels; more is a `400` before the method runs. That leaves 56 levels to wrap them in, in every app and not only here, so `askData` needs no limit of its own. Tested with a target that wraps the answer, and an export. |
| C-078.3 shared price field | accept | `examples/quotes` keeps a price per ask. |
| C-078.4 number as target | accept | The timer has its own form (`null` target), so a number is refused like any other value. Tested. |
| C-078.5 export reads every record | documented | Beside rule 7, with your numbers. |
