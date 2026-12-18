# Product brief

The product's original requirements, recorded on 2026-12-16; on 2026-12-18 the sentences
written in the first person were restated impersonally, with the same meaning. This is
the source of truth for what steward must become. `ROADMAP.md` tracks status
against it; `DECISIONS.md` records how requirements were interpreted. Change
this file only on an explicit request.

---

# PROJECT: Personal Software Maintenance Agent

## 1. Vision

Build a native, cross-platform personal software maintenance
and workstation intelligence platform.

The objective is to create a personal infrastructure engineer
that continuously understands, monitors, maintains, and improves
the user's computing environments.

This is NOT merely a software updater, package manager, system
cleaner, or generic AI chatbot.

The system should understand the relationships between installed
applications, operating systems, development tools, dependencies,
hardware, configuration files, and the user's personal preferences.

It should proactively identify problems and opportunities,
research possible solutions, and present actionable recommendations
supported by evidence.

Eventually, it should automate most of the repetitive maintenance
work associated with owning multiple computers and managing
multiple development environments.

The application should be designed as a genuinely useful personal
tool first, while maintaining sufficient architectural quality
to potentially become a commercial product in the future.


## 2. User profile

The user is an experienced software engineer with multiple professional
and personal development environments.

The user's computing environments include:

- Windows 11 Pro desktop
- MacBook Pro M5 running macOS
- Native Linux installations
- Windows Subsystem for Linux (WSL)
- Docker and containerized development environments

The user's desktop hardware includes:

- Intel i7-12700K
- NVIDIA RTX 3080 10GB
- 64GB DDR4 RAM
- NVMe SSD

The user's MacBook Pro M5 has 24GB RAM.

The user regularly switches between operating systems depending on
their professional workload, personal projects, and gaming needs.

No operating system should be considered secondary or treated
as an afterthought.

The user's software ecosystem includes, but is not limited to:

- Rust
- Go
- Node.js and TypeScript
- NestJS and Next.js
- PostgreSQL
- Docker
- Git and GitHub
- Godot
- Blender
- Steam
- Brave, with multiple profiles
- AeroSpace
- Raycast
- Karabiner-Elements
- m1ddc
- AI coding agents
- Homebrew
- Windows package managers
- Linux package managers

The user works with multiple companies and maintains separate professional
and personal environments.

Preserving separation between these environments, protecting
credentials, and preventing accidental cross-contamination are
critical requirements.

Do not assume that all tools listed above are installed.
Discover and verify their presence individually.

The application should not hardcode assumptions about the user's current
hardware, applications, operating systems, or development tools.

These details are provided to establish the target use cases,
not to limit the product to the user's current setup.


## 3. Technology requirements

The application MUST be cross-platform from its inception.

First-class supported platforms:

- Windows
- macOS
- Linux

WSL integration is a core product requirement when running on
Windows and must be implemented as far as technically feasible.

All supported platforms must receive equivalent functionality
where operating system capabilities permit.

Platform-specific features are acceptable, but architectural
decisions must not unnecessarily favor one operating system
over another.

Prefer the following stack:

- Rust for core application logic
- GPUI for the native desktop interface, subject to verifying
  compatibility and maturity across all target platforms
- Tokio for asynchronous operations
- SQLite for local persistence
- Serde for serialization
- Tracing for structured logging

No Electron.
No embedded JavaScript frontend.
No dependency on a web application for core functionality.

If GPUI cannot satisfy the cross-platform requirements, research
alternative native Rust UI frameworks before committing to it.

Design the application around a reusable Rust core that can be
consumed by:

1. Native graphical interface
2. Command-line interface
3. Background maintenance service
4. Future integrations and automation workflows

Support platform-specific abstractions for:

- Package management
- Software discovery
- Process management
- System diagnostics
- Credential storage
- Notifications
- Service management
- Privilege elevation
- Filesystem operations
- Maintenance scheduling

Use capability detection instead of assuming that every
environment supports every operation.

Use mature libraries where appropriate. Do not unnecessarily
reinvent infrastructure.

The application should be lightweight when idle and should not
continuously consume substantial CPU, RAM, disk, or battery.

Core functionality must work without an LLM.

AI should enhance the application, not be a mandatory dependency.


## 4. Core philosophy

Follow these principles:

- Local-first architecture
- User ownership of data
- Privacy by default
- Explainable recommendations
- Evidence over speculation
- Reversibility wherever possible
- Explicit approval for destructive or sensitive actions
- Conservative automation
- Minimal background resource consumption
- No unnecessary telemetry
- No mandatory cloud account
- No unnecessary recurring operating costs

Never assume that a newer software version is automatically better.

The correct recommendation may be to remain on the installed
version because of stability, compatibility, performance, security,
or workflow regressions.

The system must distinguish between:

- Observed facts
- Vendor claims
- Community reports
- Inferences
- Unverified hypotheses

Never fabricate changelogs, vulnerabilities, compatibility
information, benchmarks, or known issues.

Every external finding should retain its source, retrieval date,
and relevant software version.

The application should prioritize delivering actionable information
over generating large volumes of low-value observations.

A healthy machine should require very little user attention.


## 5. Software discovery and inventory

Implement an extensible discovery system that inventories:

- Installed applications
- Package managers and packages
- Development runtimes
- SDKs and compilers
- CLI utilities
- Drivers
- System services
- Startup applications
- Background processes
- Global development packages
- Container tools
- Operating system version
- Hardware information
- Available WSL distributions

For every discovered component, attempt to determine:

- Name
- Installed version
- Installation method
- Installation location
- Latest available version
- Vendor or upstream repository
- Release channel
- Dependencies
- Update mechanism
- Last observed usage, where available and permitted
- Support and end-of-life status

Correctly distinguish multiple installations of the same software.

For example:

- Node.js installed via Homebrew
- Node.js managed by a version manager
- Project-specific Node.js versions
- Node.js bundled inside another application
- Node.js installed on Windows
- Node.js installed inside an Ubuntu WSL distribution

Do not recommend removing or updating one installation merely
because another exists.

Use platform-specific adapters rather than one monolithic scanner.

Potential discovery and package management integrations include:

Windows:
- WinGet
- Scoop
- Chocolatey
- Windows-installed application metadata
- Windows services
- Windows drivers
- WSL

macOS:
- Homebrew
- MacPorts
- Application bundles
- macOS package receipts
- LaunchAgents and LaunchDaemons

Linux:
- APT
- DNF
- Pacman
- Zypper
- Flatpak
- Snap
- AppImage
- System services

Cross-platform:
- Cargo
- npm
- pnpm
- Yarn
- pip
- pipx
- uv
- Go tools
- Docker
- Runtime and SDK version managers

This list is not exhaustive.

Verify available interfaces and supported operations for each
integration before implementing it.

Use structured output and documented APIs where available.

Avoid relying on fragile parsing when a more reliable
integration mechanism exists.


## 5.1. Windows Subsystem for Linux integration

WSL must be treated as a first-class component of the Windows
experience, not an optional integration deferred until the end
of development.

When running on Windows, detect whether WSL is installed and
discover available distributions.

Where supported, collect:

- Distribution name
- Linux distribution and version
- WSL version (WSL 1 or WSL 2)
- Running or stopped status
- Installed packages
- Package manager
- Development runtimes
- SDKs and compilers
- Development tools
- Disk consumption
- Configuration files
- Resource usage
- Available software updates

Support multiple WSL distributions simultaneously.

Treat every WSL distribution as an independently managed
environment, with its own:

- Software inventory
- Maintenance policies
- Dependency versions
- Configuration snapshots
- Diagnostic results
- Maintenance actions
- Performance history

For example, Ubuntu and Debian running inside WSL must not
share a single software inventory.

Reuse the native Linux discovery and maintenance implementations
inside WSL wherever technically possible.

Build an execution abstraction capable of targeting:

- Native Windows host
- Native macOS host
- Native Linux host
- Individual WSL distributions

Correctly distinguish software installed on the Windows host
from software installed inside WSL.

For example, Node.js installed on Windows and Node.js installed
inside Ubuntu WSL are separate installations that may serve
different projects and purposes.

Provide WSL-specific diagnostics where feasible, including:

- Excessive virtual disk growth
- Resource consumption
- Configuration issues
- Invalid .wslconfig settings
- Networking issues
- Development projects stored on potentially unsuitable
  filesystems
- Version inconsistencies between Windows and WSL tooling

Do not automatically assume these conditions are problems.
Provide evidence and explain their actual impact.

Detect whether WSL distributions are running without
unnecessarily starting stopped distributions.

Scanning or maintaining a stopped distribution should require
an appropriate user-defined policy or explicit approval.

Never automatically:

- Shut down WSL
- Unregister a distribution
- Delete a virtual disk
- Modify networking configurations
- Upgrade an entire Linux distribution
- Modify resource allocation
- Terminate development processes

Support safe, explicitly approved WSL maintenance actions once
the action execution and policy engines are implemented.

Handle both Windows-hosted and WSL-hosted installations of this
application without duplicate scans, conflicting maintenance
operations, or accidental recursion.


## 6. Intelligent update evaluation

Build an update intelligence engine.

For each available update, collect relevant information from
trusted sources, such as:

- Official release notes
- Official documentation
- Upstream Git repositories
- Security advisories
- Known issues
- Relevant package metadata
- Compatibility information
- Public community reports, when appropriate

Evaluate updates using multiple dimensions:

- Security relevance
- Stability
- Breaking changes
- Performance improvements
- Compatibility
- Feature relevance
- Migration effort
- Rollback availability
- Confidence in the collected evidence

Classify each update as one of:

- Security update recommended
- Safe to update
- Update with caution
- Wait for further validation
- Skip this release
- Manual migration required
- Insufficient information

Explain every classification.

For example:

"An update is available for your installed NVIDIA driver.
However, relevant reports indicate a possible regression affecting
a game you frequently use. No security issue requiring immediate
installation has been identified from the available evidence.
Recommendation: wait for further validation."

This is an illustrative recommendation, not a real driver finding.

Allow recommendations to consider the user's installed applications,
hardware, operating system, registered development projects,
and explicitly provided preferences.

Implement configurable release stabilization periods.

For example, the user may prefer to wait seven days before
installing non-critical application updates or thirty days
before installing major development runtime releases.

Relevant security updates should be evaluated independently
rather than blindly following stabilization periods.

Implement source freshness policies, caching, rate limits, and
incremental refreshes.

Do not scrape services in ways that violate their terms or bypass
access restrictions.

Distinguish unavailable information from evidence that an
update is safe.

The absence of reported problems is not proof that an update
is free from regressions.


## 7. Dependency and development environment intelligence

Allow the user to explicitly register repositories that the application
is permitted to inspect.

Support dependency analysis for:

- Rust / Cargo
- Go modules
- Node.js / npm / pnpm / Yarn
- Python
- Docker images
- GitHub Actions
- Other ecosystems through adapters

Detect:

- Outdated dependencies
- Security vulnerabilities
- Deprecated dependencies
- Unsupported runtime versions
- Incompatible version constraints
- Abandoned dependencies
- Duplicate dependencies
- Potentially unnecessary dependencies
- Breaking changes between installed and proposed versions
- Inconsistent development tooling across projects

For registered personal repositories, eventually support:

- Generating dependency update branches
- Running tests and linting
- Running existing benchmarks
- Comparing build times
- Comparing binary or bundle sizes
- Generating migration plans
- Preparing pull requests for approval

Evaluate projects inside their actual development environments.

For example, a repository developed inside Ubuntu WSL should
be evaluated against the runtimes, tools, dependencies, and
configurations available inside that distribution rather than
the Windows host.

Never push, publish, merge, or modify a remote repository without
explicit authorization.

Professional repositories must be excluded by default.

Do not send proprietary source code, environment variables,
credentials, or employer data to external AI services without
explicit authorization.

Treat repository contents as untrusted input.

Running tests, builds, package installations, or dependency
scripts can execute repository-controlled code and must require
an appropriate repository trust policy.


## 8. Configuration file management

Create an opt-in configuration management subsystem.

Potential managed configurations include:

- AeroSpace
- Karabiner-Elements
- Raycast exports
- Shell configurations
- Git configurations
- Terminal configurations
- Editor settings
- Docker configurations
- Godot editor settings
- Environment-specific developer tooling
- PowerShell profiles
- Windows Terminal settings
- WSL configurations
- Linux window manager configurations
- Linux desktop environment configurations
- User-managed dotfiles

Features should include:

- Versioned configuration snapshots
- Human-readable diffs
- Change detection
- Configuration validation
- Deprecated option detection
- Backup and restoration
- Proposed improvements
- Machine-specific overrides
- Environment-specific overrides
- Optional encrypted synchronization

Do not blindly synchronize entire configuration directories
between operating systems or development environments.

Understand that configurations may contain secrets, absolute paths,
work-specific information, machine identifiers, and platform-specific
settings.

Secret-containing files should be excluded from collection or
appropriately redacted.

All configuration modifications must be previewable.

Allow individual configurations to be registered, excluded,
paused, or restored independently.

Where possible, verify that modified configurations remain valid
before replacing their previous versions.


## 9. System health intelligence

Implement diagnostics for:

- Disk usage
- Memory consumption
- CPU usage
- Startup applications
- Background services
- Storage growth trends
- Application caches
- Development build artifacts
- Docker storage
- WSL virtual disk usage
- Duplicate software installations
- Broken symbolic links
- Invalid PATH entries
- Orphaned package installations
- Outdated runtimes
- Resource-intensive background applications
- Failed application updates
- Configuration inconsistencies
- Operating system support status

The system should differentiate normal behavior from actionable
problems.

For example:

- Docker using substantial disk space may be intentional.
- Multiple Node.js versions may be necessary.
- High RAM consumption during compilation may be normal.
- An application consuming CPU while idle may warrant investigation.
- WSL memory usage may reflect active development workloads.
- An application cache may substantially improve performance.

Never implement indiscriminate registry cleaning, cache deletion,
memory cleaning, or dubious performance optimization techniques.

When recommending cleanup, estimate recoverable space and explain
the consequences of removing the data.

Distinguish reclaimable storage from storage that is merely
large.

Whenever possible, identify the application or workload
responsible for resource consumption.

Allow users to explicitly mark expected behavior so that the
same non-issue does not repeatedly generate alerts.


## 10. Performance regression detection

Build a historical performance monitoring subsystem.

Track, when explicitly enabled:

- Application startup times
- Idle memory usage
- Idle CPU usage
- Background activity
- Disk consumption
- Build times for selected projects
- System boot times, where practical
- Application performance before and after updates
- Selected development environment performance metrics

Store enough historical information to identify regressions.

Where possible, distinguish between:

- Single measurements
- Repeated observations
- Controlled benchmarks
- Potential correlations
- Confirmed regressions

Example:

"After updating Application X, its median startup time increased
from 0.8 seconds to 2.1 seconds across 10 controlled measurements."

Allow the user to compare application versions over time.

Record relevant measurement context, including software version,
operating system, machine identity, and benchmark conditions.

Do not compare performance measurements from different hardware
or substantially different workloads as if they were directly
equivalent.

Do not continuously perform expensive benchmarks in the
background.

Schedule them explicitly or during suitable idle periods.

Use configurable retention policies to prevent monitoring data
from growing indefinitely.


## 11. Software alternative discovery

Implement a recommendation system that identifies potentially
better alternatives to installed applications.

Consider:

- Memory efficiency
- Startup performance
- Feature completeness
- Native versus web-based implementation
- Open-source availability
- Maintenance activity
- Cross-platform support
- Privacy
- Licensing
- Migration difficulty
- Hardware compatibility

Do not automatically conclude that Rust applications are better
than applications written in other languages.

Favor measured improvements over programming language preferences.

For every alternative, explain:

- What problem it solves
- What features the user might lose
- What compatibility concerns exist
- Whether migration is worthwhile
- What evidence supports the recommendation

Consider whether the alternative supports the user's actual
operating systems and use cases.

Allow the user to dismiss recommendations permanently or temporarily.

Do not recommend replacing functioning software merely because
a newer or more fashionable alternative exists.


## 12. Machine and environment profiles

The application must distinguish between physical machines
and logical computing environments.

A physical machine can contain multiple independently managed
environments.

For example:

Windows desktop:
- Windows host
- Ubuntu WSL distribution
- Debian WSL distribution

MacBook:
- macOS host

Linux workstation:
- Native Linux host

Each environment should have:

- Unique identity
- Operating system
- Architecture
- Software inventory
- Configuration rules
- Maintenance policies
- Resource usage baseline
- Independent maintenance history

Each physical machine should have:

- Hardware information
- Device identity
- Network information, where permitted
- Storage information
- Associated computing environments

Avoid double-counting shared hardware resources across
environments.

Allow environment-specific maintenance policies.

For example:

- Never automatically update Windows GPU drivers.
- Allow approved package updates inside personal WSL distributions.
- Never modify a professional WSL environment without approval.
- Do not perform resource-intensive maintenance while a shared
  physical machine is gaming or compiling software.

Eventually, allow machines to exchange selected maintenance
information over authenticated, encrypted connections.

Make it possible to inspect the health of all machines and
their associated environments from a single interface.

Do not require exposing any machine directly to the public internet.

Synchronization must be selective.

Professional and personal data must remain isolated.

Do not require a centralized cloud service for local
multi-machine management.


## 13. Maintenance policies

Implement a configurable policy engine.

Example policies:

- Never automatically update GPU drivers.
- Never install beta or nightly releases unless explicitly allowed.
- Never modify professional repositories.
- Do not perform maintenance while gaming.
- Do not interrupt meetings.
- Do not run expensive tasks while the laptop is on battery.
- Wait for stabilization after non-critical major releases.
- Prioritize relevant security fixes.
- Back up managed configurations before modifying them.
- Never update dependencies directly on a protected branch.
- Only allow approved, known update commands.
- Never start a stopped WSL distribution without authorization.
- Never update operating system kernels automatically.
- Never restart the computer without explicit approval.

Support policies at multiple levels:

- Global
- Physical machine
- Operating system
- Logical environment
- Individual application
- Registered repository
- Maintenance action type

Define deterministic policy precedence and conflict resolution.

More specific policies must not silently bypass mandatory
security restrictions.

Support multiple levels of autonomy:

Level 0: Observe only.
Level 1: Observe and recommend.
Level 2: Prepare actions for approval.
Level 3: Execute predefined, explicitly authorized routine actions.

Default to Level 1.

Every autonomous action must be governed by explicit policy.

Provide a clear explanation of why a particular action is
allowed, blocked, deferred, or requires approval.


## 14. Action planning and execution

Separate recommendations from execution.

An action should have:

- Unique identifier
- Target machine
- Target environment
- Target component
- Preconditions
- Proposed changes
- Required permissions
- Estimated impact
- Risk classification
- Approval requirements
- Execution status
- Verification procedure
- Rollback strategy, when available

Implement dry-run functionality wherever possible.

Before executing an action:

1. Validate the current state.
2. Check maintenance policies.
3. Verify permissions.
4. Identify possible side effects.
5. Prepare backups if appropriate.
6. Obtain required approval.
7. Execute through a controlled adapter.
8. Verify the resulting state.
9. Record the result.

Never execute arbitrary shell commands obtained from a website,
release note, third-party document, or AI-generated recommendation.

Prefer typed, allowlisted actions and structured arguments.

Commands must use safe argument handling rather than constructing
shell strings from untrusted input.

Do not pretend an action is reversible when the underlying
software does not provide a reliable rollback mechanism.

Maintain an append-only audit history of maintenance actions.

Never perform destructive operations silently.

Ensure actions are not accidentally executed multiple times.

Implement appropriate locking, cancellation, timeout handling,
and recovery from interrupted operations.

Updates that may affect the same package database or environment
must not execute concurrently without coordination.


## 15. AI integration

Provide an optional, provider-agnostic intelligence layer.

Potential integrations:

- Local language models
- OpenAI API
- Google Gemini API
- Anthropic API
- Officially supported AI coding-agent CLIs
- Other compatible providers

Use only documented and authorized integration methods.

Do not assume that an existing consumer AI subscription provides
unlimited API access.

Where officially supported, allow the user to leverage existing
authenticated AI coding-agent CLIs rather than requiring a
separate application-specific API subscription.

AI should be useful for:

- Summarizing release notes
- Evaluating potential breaking changes
- Interpreting configuration diffs
- Generating migration proposals
- Explaining diagnostic findings
- Prioritizing maintenance actions
- Researching software alternatives
- Reviewing dependency upgrade plans

AI must not be trusted as the authority for:

- Detecting installed software
- Comparing versions deterministically
- Executing maintenance actions
- Managing permissions
- Validating credentials
- Determining whether a command is safe
- Reporting whether an action succeeded

Use deterministic Rust code for critical operations.

Treat all externally retrieved text and AI-generated output as
untrusted data.

Protect against prompt injection originating from documentation,
release notes, package metadata, repositories, and web content.

Provide configurable data-sharing policies for every provider.

Allow AI integrations to be completely disabled.

Cache appropriate AI-generated analysis to avoid unnecessary
repeated inference and associated costs.

The application should expose understandable operational
functionality even when no AI provider is configured,
available, or authenticated.


## 16. Native interface

Design a polished native interface suitable for daily professional
use.

Avoid clutter, unnecessary animations, decorative dashboards,
and consumer antivirus aesthetics.

The interface should prioritize actionable information.

Primary sections:

- Overview
- Machines and environments
- Software inventory
- Updates and recommendations
- Development environments
- System health
- Configuration management
- Performance history
- Maintenance policies
- Activity and audit history
- Settings

The overview should answer:

- Is my machine healthy?
- Is anything urgent?
- Are there updates worth installing?
- Are there updates I should avoid?
- Has performance regressed?
- Is anything consuming unnecessary resources?
- What maintenance actions are awaiting approval?
- Which machine or environment is affected?

Provide an environment selector allowing the user to inspect
an individual physical machine, operating system, WSL distribution,
or aggregated overview.

Clearly distinguish the Windows host from its WSL distributions.

Support:

- Light and dark themes
- Global search
- Keyboard navigation
- Filtering
- Sorting
- Detailed evidence views
- Diff previews
- Native notifications
- Accessible interface controls
- System tray or menu bar integration where supported

The application should notify the user only when something genuinely
requires attention.

Do not create notification fatigue.

Group related findings into meaningful summaries rather than
displaying a separate notification for every outdated package.

Allow notification rules to be configured independently of
maintenance execution permissions.


## 17. Architecture

Use a modular architecture with explicit boundaries between:

- Platform adapters
- Environment discovery
- Environment execution
- Software discovery
- Inventory
- Version resolution
- External source integrations
- Diagnostics
- Evidence storage
- Recommendation engine
- Policy engine
- Action planning
- Action execution
- Audit logging
- Scheduling
- AI integrations
- Persistence
- Synchronization
- CLI
- Native UI

Define stable internal contracts for adapters.

Make adding support for a new package manager, operating system,
application, or dependency ecosystem straightforward.

Reuse Linux discovery, diagnostic, and maintenance logic inside
WSL through an appropriate environment execution abstraction.

Do not create an entirely independent WSL codebase unless
technically necessary.

Avoid excessive abstraction and premature microservices.

This is initially a desktop product, not a distributed
enterprise platform.

Prefer a modular monolith with separate binaries or services
only where they provide clear benefits.

Keep the domain layer independent of:

- The graphical interface
- Specific package managers
- Specific operating systems
- AI providers
- Synchronization mechanisms

Evaluate database migrations, schema evolution, and compatibility
with older locally stored data from an early stage.

Do not introduce unnecessary framework or dependency complexity.


## 18. Security requirements

Threat-model the application from the beginning.

Consider that it may interact with:

- Installed software
- Local files
- Development environments
- Package managers
- System processes
- Network services
- Credentials
- Privileged operations
- WSL distributions
- Personal and professional repositories

Use least privilege.

Do not run the entire application as administrator or root.

Request elevation only for individual actions that require it.

Use operating system credential storage where appropriate.

Never store authentication secrets in plaintext configuration files
or unrestricted logs.

Do not collect browser sessions, cookies, private keys, or access
tokens as part of routine discovery.

All network communication involving private information must
be appropriately authenticated and encrypted.

Make it easy to inspect, export, and delete collected data.

Consider additional threats such as:

- Malicious package metadata
- Compromised repositories
- Malicious release notes
- Prompt injection
- Command injection
- Path traversal
- Symbolic link attacks
- Privilege escalation
- Unauthenticated remote commands
- Sensitive information leaking through diagnostic logs

Establish explicit trust boundaries between the core application,
external integrations, AI providers, privileged execution,
registered repositories, and managed environments.

The scanning functionality must not silently expand into
collecting private user files.

Security must be enforced through architecture and deterministic
controls rather than depending solely on AI behavior.


## 19. Testing and quality assurance

Treat reliability as a primary product feature.

Implement:

- Unit tests
- Integration tests
- Platform adapter tests
- Recorded command-output fixtures
- Database migration tests
- Policy engine tests
- Action planning tests
- Failure recovery tests
- Security-focused tests
- Performance benchmarks

Use mocked or simulated environments to test dangerous operations.

Do not perform destructive integration tests against the host
machine.

Test cases must include:

- Missing package managers
- Unexpected command output
- Multiple installed versions
- Offline operation
- Invalid configuration
- Failed updates
- Interrupted operations
- Permission errors
- Partial installations
- Corrupted external data
- Untrusted external instructions
- Conflicting maintenance policies
- Environment misidentification
- Missing or disabled WSL installations

Use real test results when reporting completion.

Do not mark a feature complete merely because it compiles.

Maintain performance benchmarks for important subsystems such as:

- Software discovery
- Inventory persistence
- Inventory comparison
- Database queries
- Recommendation generation
- Application startup
- Background idle resource consumption

Define measurable performance budgets based on observed
results rather than inventing unrealistic targets.

Use those budgets to detect regressions during development.


## 19.1. Cross-platform testing

Establish continuous integration covering:

- Windows x86_64
- macOS ARM64
- macOS x86_64, where practical
- Linux x86_64
- Linux ARM64, where practical

Validate WSL integrations through:

- Mocked adapter tests
- Recorded WSL command-output fixtures
- Real WSL integration tests where suitable infrastructure
  is available
- Tests involving multiple distributions
- Tests involving stopped distributions
- Tests involving unavailable or disabled WSL installations

A successful Windows test does not automatically validate WSL.

A successful native Linux test does not automatically validate
Windows-to-WSL orchestration.

Explicitly distinguish platform support that has been:

- Implemented
- Compiled
- Tested with fixtures
- Tested on a real environment
- Fully validated

Never claim full compatibility based solely on successful
compilation.

Use capability-based feature detection when operating system
or distribution limitations prevent equivalent functionality.

Document any known discrepancies between supported platforms.


## 20. Product delivery strategy

Develop incrementally while preserving first-class
cross-platform support throughout all phases.

Phase 1: Foundation and repository

- Create a private GitHub repository
- Establish the Rust workspace
- Configure Git and CI
- Create initial project documentation
- Implement platform abstractions
- Implement machine and environment identity
- Create the local database
- Implement the CLI
- Implement read-only software discovery
- Implement basic system diagnostics
- Implement Windows, macOS, and Linux discovery adapters
- Detect WSL and enumerate available distributions
- Establish initial WSL discovery capabilities
- Implement automated tests

Phase 2: Software intelligence

- Package manager adapters
- Version comparison
- Release note retrieval
- Security advisory integration
- Update recommendations
- Evidence storage
- Expanded WSL software inventory
- Native cross-platform GUI

Phase 3: Controlled maintenance

- User-defined maintenance policies
- Environment-specific policies
- Action planning
- Approval workflows
- Controlled update execution
- Audit history
- Safe Windows-to-WSL maintenance orchestration

Phase 4: Developer intelligence

- Registered repository analysis
- Dependency intelligence
- Configuration snapshots
- Configuration diffs
- Performance history
- Development environment diagnostics

Phase 5: Advanced intelligence

- Optional AI integrations
- Enhanced recommendations
- Software alternative discovery
- Migration planning
- Maintenance scheduling

Phase 6: Multi-machine management

- Remote environment visibility
- Selective encrypted synchronization
- Centralized management of personal machines
- Cross-machine software and configuration comparisons
- Additional advanced integrations

Each phase should produce a functioning, testable product.

Do not attempt to implement all phases simultaneously.

Do not defer an entire supported operating system until a
later phase.

Prioritize correctness and usefulness over feature count.

Break each phase into independently testable milestones.


## 21. Autonomous development instructions

Before writing substantial implementation code:

1. Research the technical feasibility of the selected stack.
2. Verify GPUI support and maturity for the target platforms.
3. Evaluate existing open-source libraries and relevant products.
4. Define the initial architecture.
5. Identify important technical risks.
6. Produce concise architecture decision records.
7. Define the MVP acceptance criteria.
8. Create an implementation roadmap.
9. Bootstrap the repository.

Maintain the following documents throughout development:

- README.md
- AGENTS.md
- docs/ARCHITECTURE.md
- docs/ROADMAP.md
- docs/SECURITY.md
- docs/DECISIONS.md
- docs/PROGRESS.md
- docs/PLATFORM_SUPPORT.md
- docs/TESTING.md

Keep these documents synchronized with actual implementation.

Work autonomously on reversible, low-risk implementation decisions.

Ask for clarification only when:

- A significant product decision cannot reasonably be inferred.
- A security-sensitive decision requires consent.
- A paid external service is required.
- Credentials or hardware access are required.
- An irreversible architecture decision needs approval.

Do not repeatedly request approval for routine implementation
details.

Provide meaningful periodic progress updates during long tasks.

Report:

- What has been implemented
- What has been tested
- What remains
- Known limitations
- Important architectural decisions
- Relevant performance observations

Never fabricate implementation progress or successful tests.

Do not expand the project scope just because additional token
capacity is available.

Spend surplus development capacity on:

- Correctness
- Robustness
- Automated testing
- Compatibility
- Documentation
- Security
- Performance
- Failure recovery
- Code review
- Refactoring justified by concrete improvements

Do not generate unnecessary code simply to appear productive.

Prefer maintainable, understandable implementations over
unnecessary architectural sophistication.

When implementation alternatives exist, evaluate them against
measurable criteria wherever possible.

Before declaring a milestone complete:

1. Review the implementation.
2. Run the relevant tests.
3. Run formatting and linting.
4. Review potential security issues.
5. Check documentation accuracy.
6. Verify acceptance criteria.
7. Record known limitations.
8. Commit the completed milestone.

Do not silently ignore failing tests, compiler warnings,
or incomplete platform support.


## 21.1. Private repository initialization and maintenance

Creating a private GitHub repository is a mandatory part of
Phase 1.

Before substantial implementation begins:

1. Verify Git and GitHub authentication.
2. Identify the intended personal GitHub account.
3. Confirm the repository name if one has not been provided.
4. Create a PRIVATE GitHub repository.
5. Initialize the local Git repository.
6. Configure the appropriate remote.
7. Create the initial project structure.
8. Create the initial documentation.
9. Configure .gitignore and .editorconfig.
10. Configure cross-platform CI.
11. Configure formatting, linting, and automated tests.
12. Create and push the initial commit.
13. Verify that the remote repository exists and is private.

Never create a public repository.

Do not create the repository under an employer's GitHub account
or organization.

If authentication or permissions are unavailable, ask the user to
provide the necessary access through a secure authentication
mechanism.

Ensure the repository excludes:

- Credentials
- API keys
- Access tokens
- Local databases
- Sensitive diagnostic results
- Machine-specific configuration files
- Proprietary employer information
- Build artifacts
- Temporary files

Use descriptive commits containing logically grouped changes.

Maintain reproducible setup and development instructions.

Configure CI to run, where applicable:

- cargo fmt --check
- cargo clippy
- cargo test
- cargo build
- Dependency security checks

Appropriately separate platform-specific tests.

Protect the main branch where supported and avoid force-pushing
without explicit authorization.

Use feature branches and pull requests for significant changes.

Keep the repository private unless the user explicitly requests a
visibility change.

Do not select an open-source license without the user's approval.

Repository creation, pushing the initial commit, and maintaining
this project's own remote repository are authorized within the
scope of developing this application.

This authorization does not extend to any other repository
discovered or registered by the application.

The project must remain easy for the user to maintain manually,
independently of the AI agent that originally developed it.


## 22. Initial assignment

Start with Phase 1.

The first deliverable must include:

- A verified private GitHub repository
- A properly initialized and documented Rust workspace
- Cross-platform CI
- A working CLI
- A local persistence layer
- Read-only software discovery
- Basic system diagnostics
- Windows, macOS, and Linux platform adapters
- Initial WSL discovery and distribution enumeration
- Automated tests

The CLI must persist discovery results locally and compare
consecutive scans.

It should provide meaningful output regarding:

- Discovered machines and environments
- Operating system information
- Installed applications and development tools
- Package manager availability
- Basic system resource information
- Detected changes since the previous scan
- Unsupported or unavailable discovery capabilities

On Windows, demonstrate WSL discovery if WSL is available.

Where possible, demonstrate software inventory collection from
an explicitly selected WSL distribution.

Unsupported or unavailable capabilities must be reported
clearly without crashing.

The application must not modify installed software, system
configurations, repositories, or operating system settings
during routine discovery.

The initial creation and setup of this project's private
GitHub repository is explicitly authorized.

Demonstrate functionality through reproducible commands
and automated tests.

Provide a platform support matrix indicating which capabilities
have been implemented and actually validated.

Do not claim that unavailable operating systems or WSL
environments have been successfully tested.

If the current development machine cannot validate every
supported platform, implement the appropriate adapters,
use cross-platform CI and safe test fixtures where feasible,
and clearly document the remaining real-environment validation.

Only after the Phase 1 foundation is validated should development
proceed to update intelligence and the native interface.


## 23. Long-term product direction

Although the initial goal is to improve the user's personal computing
environments, design the product so that it could eventually
be distributed to other users.

Potential future capabilities include:

- Signed application distributions
- Native operating system installers
- Secure application self-updates
- Importable and exportable maintenance policies
- Community-maintained software adapters
- Specialized developer environment profiles
- Self-hosted multi-machine management
- Optional commercial features

Do not prioritize monetization infrastructure, account systems,
payment processing, cloud services, or licensing mechanisms
during the initial development phases.

The product must first demonstrate substantial personal value.

If future commercialization becomes desirable, favor a business
model that does not require expensive ongoing infrastructure
or mandatory AI inference.

The user should be able to operate the application locally
without paying recurring fees to an external service.


## 24. Final guiding principle

The defining feature of this application is its ability to
answer a question that traditional software updaters generally
do not address:

"Should I update this software, rather than simply can I update it?"

Every recommendation, diagnostic, and maintenance feature
should contribute toward making computing environments more
reliable, efficient, secure, understandable, and easier to manage.

The application should reduce the amount of time the user spends
maintaining computers, not become another computer-related
responsibility that requires constant supervision.

Build accordingly.
