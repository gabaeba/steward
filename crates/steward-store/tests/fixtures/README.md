# Store fixtures

| File | Provenance |
|---|---|
| `v1.sql` | synthesized: a schema v1 database as SQL text (AGENTS.md forbids committing database files). The `CREATE` statements are migration 1 verbatim. Rows follow the JSON and key shapes written by the v1 binary (commit 67fe36b), checked against a real v1 database from this PC, with the machine id, hostname, user name and GUID replaced. One scan holds a row from every v1 component source, which no real machine would have, so the migration backfill is covered for each. The file was loaded into SQLite and read back with the v1 binary before use. |
