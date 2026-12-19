---
name: plan-code-structure
description: Decide modules, files and dependency direction before writing new code or adding a feature, so each part has one responsibility and can be read, tested and changed on its own. Use before writing code that has more than one responsibility, and before adding a feature to an existing codebase.
---

# Plan the code structure

Good structure means a future change touches one place, and a reader can understand one part without loading the rest. One 600-line file that parses input, holds state, applies the rules, saves data and draws the screen fails both tests. So do thirty 20-line files. Aim for the structure the problem already has.

## New code

1. **List the responsibilities.** Write down every distinct thing the program has to do or know. Typical ones are reading input or arguments, validating it, the core rules or algorithm, the data structure behind them, state and its transitions, storage or network access, presentation, and wiring.

2. **Group them by what makes them change.** Things that change for the same reason stay together. Things that change for different reasons get separate modules. The output format, the storage format and a business rule each change on their own schedule.

3. **Separate pure logic from effects.** Rules, calculations, parsing and state transitions go in modules that take values and return values, with no files, network, clock, DOM or console. Effects live at the edges and call inward. This makes the core testable without mocks, and it is usually the most valuable line you will draw.

4. **Fix the direction.** Dependencies point one way: entry point, then edges (UI, storage, CLI), then core. Core never imports an edge, and there are no cycles.

5. **Give state one owner.** Each piece of state lives in one module, and only that module modifies it. Keep domain state apart from view state and caches.

6. **Validate once, at the boundary.** The entry layer checks input and hands clean values inward. Inner modules state what they expect in a comment and trust it. Do not check the same thing again at every layer.

7. **Name each module after what it owns** (`scheduler`, `layout`, `file-store`), not after its kind (`utils`, `helpers`, `manager`, `common`). If you cannot name it, it is not one thing yet.

8. **Write the map before the code.** One line per module: its job in a sentence, and what it depends on. Put the map in your plan, and in the README or architecture note when the task asks for one. Build the core first, with its tests, and the edges after.

Example map for a command-line tool that checks the links in Markdown files:

```
core/extract.js       pure: Markdown text to a list of links
core/classify.js      pure: link and response status to ok, broken or skipped
net/fetch-status.js   makes the HTTP requests, with a concurrency limit
cli/args.js           argv to options; all input validation happens here
cli/report.js         results to text or JSON
cli/main.js           wires the parts: read files, extract, fetch, classify, report
test/core/*.test.js   one test file per core module
test/cli/main.test.js end to end, with a fake fetch
```

## Checks on the plan

- Each module's job fits one sentence without "and".
- Pick two changes someone is likely to ask for next. Each should touch one or two modules. If one of them touches most of the modules, the cut is in the wrong place.
- Merge a module back when it is tiny (roughly under 40 lines) with a single caller, when it only forwards calls, or when it needs most of another module's internals to do its job. A boundary that everything crosses all the time is not a boundary.
- The entry file reads like a table of contents. It creates the parts and connects them, and holds no rules.
- In a UI, the data the user edits (a document, a workload, a cart) is domain state. It lives in a core module, together with the functions that change it. Each view that draws from it (a chart, an editor, a results table) is a module of its own. A file that holds the data, draws every view and handles every event has three jobs.

For scale: a few hundred lines with two or three responsibilities is usually an entry file plus two or three modules. A 1,500-line application is usually eight to twelve source files in two or three folders, such as `core/` and `ui/`. One or two files at that size means responsibilities are fused. Dozens means they were shredded.

## Inside a module

- Start the file with a short comment: what the module owns, its invariants, and what it expects from callers.
- Name the numbers. Sizes, limits, durations and thresholds become named constants next to the code that owns them.
- Choose data structures for the stated scale. When the task gives sizes or limits, work out the cost of the main operations and make sure no linear scan hides inside a loop.

## Tests

Tests follow the modules: one test file per module, with shared fixtures in one support file. Test the pure core thoroughly, including edge cases and invariants, and cover the edges with a few integration cases. If you ran an ad-hoc check while building, such as a randomized replay or a comparison against a simple model, keep it as a test instead of throwing it away.

## Existing code

- Learn the layout first. Read the README or contributing notes, and look at how two existing features are spread across files. That is the pattern to follow, even if you would have chosen differently.
- Put each piece of the change in the module that already owns that concern. A feature usually touches several layers a little, not one file a lot.
- Extend what exists before adding something parallel. Reuse the project's helpers, error style and naming.
- Add a new module only for a new responsibility. Restructure existing code only when the change cannot be made cleanly without it, and say that you did.
