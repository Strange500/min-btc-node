# min-btc-node agent instructions

Read [the project memory index](memory/INDEX.md) at the start of each task, then read the entries relevant to the work. Verify branch-sensitive facts against the current checkout.

Before finishing each task, update project memory with lasting project facts, requirements, decisions and their rationale, changed verification steps, or open follow-ups learned during the task. Include these updates with related code or documentation changes. Update the index when an entry is added, moved, or removed. If nothing durable changed, leave memory as it is.

Keep memory concise and link to source code or canonical documentation. Keep credentials, private keys, recovery words, wallet descriptors, and personal data out of project memory.

## Work organization

Use child agents for tasks that benefit from independent work or review. Reuse agents whose domain fits the task; create a new agent when a subject warrants distinct ongoing attention.

- **development:** node networking, chain scanning, wallet and device integration.
- **review:** review of changes, regressions and security.
- **ui:** terminal interface and user workflows.

Give each agent a precise task and the necessary context. Ask the review agent to review significant changes. Use separate Git worktrees for parallel edits. Report participating agents and their conclusions.

## Model selection and delegation

Match the model and reasoning effort to the task. Prefer a fast model and low effort for simple research or summaries, the primary model and medium effort for routine development and tests, and an appropriate model and high effort for complex analysis, security review, or difficult debugging when available.

Reuse idle agents and adjust their model or effort as needed. Use models from configured providers. Report the agents, models, and reasoning efforts used. If a model change fails, report it and continue with the available model.
