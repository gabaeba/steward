-- A steward schema v1 database (Phase 1), as SQL. The CREATE statements are migration 1
-- verbatim; the rows are synthesized in the shapes v1 wrote (see README.md).
CREATE TABLE machines (
    id TEXT PRIMARY KEY,
    hostname TEXT,
    identity_stable INTEGER NOT NULL,
    hardware TEXT NOT NULL,
    first_seen INTEGER NOT NULL,
    last_seen INTEGER NOT NULL
);
CREATE TABLE environments (
    id TEXT PRIMARY KEY,
    machine_id TEXT NOT NULL REFERENCES machines(id) ON DELETE CASCADE,
    kind TEXT NOT NULL,
    name TEXT NOT NULL,
    attributes TEXT NOT NULL,
    first_seen INTEGER NOT NULL,
    last_seen INTEGER NOT NULL
);
CREATE TABLE scans (
    id INTEGER PRIMARY KEY,
    environment_id TEXT NOT NULL REFERENCES environments(id) ON DELETE CASCADE,
    started_at INTEGER NOT NULL,
    duration_ms INTEGER NOT NULL,
    os TEXT,
    resources TEXT NOT NULL,
    capabilities TEXT NOT NULL,
    findings TEXT NOT NULL
);
CREATE INDEX scans_by_environment ON scans(environment_id, id);
CREATE TABLE components (
    scan_id INTEGER NOT NULL REFERENCES scans(id) ON DELETE CASCADE,
    key TEXT NOT NULL,
    kind TEXT NOT NULL,
    name TEXT NOT NULL,
    version TEXT,
    source TEXT NOT NULL,
    install_hint TEXT,
    location TEXT,
    canonical TEXT,
    publisher TEXT,
    PRIMARY KEY (scan_id, key)
);

INSERT INTO machines VALUES ('m1', 'box', 1, '{"cpu_brand":"CPU","physical_cores":12,"logical_cpus":20,"total_memory_bytes":68448018432}', 1797449000000, 1797449900000);

INSERT INTO environments VALUES ('m1:host', 'm1', 'host', 'host', '{}', 1797449000000, 1797449900000);
INSERT INTO environments VALUES ('m1:wsl:Ubuntu-26.04', 'm1', 'wsl', 'Ubuntu-26.04', '{"default":"true","docker_desktop":"false","lxss_guid":"{00000000-0000-0000-0000-000000000001}","state":"Running","wsl_version":"2"}', 1797449000000, 1797449900000);

INSERT INTO scans VALUES (1, 'm1:host', 1797449000000, 1040,
 '{"family":"windows","name":"Windows 11 Pro","version":"26H2","build":"26300.10251","kernel":null,"arch":"x86_64"}',
 '{"memory_available_bytes":45924827136,"swap_total_bytes":4294967296,"swap_used_bytes":0,"uptime_secs":10999,"load_average":null,"disks":[{"mount":"C:\\","fs":"NTFS","total_bytes":1999240163328,"available_bytes":772145913856,"removable":false}],"wsl_vhdx_bytes":null}',
 '[{"id":"identity","status":"available","detail":null,"item_count":null,"duration_ms":0},{"id":"os","status":"available","detail":null,"item_count":null,"duration_ms":0},{"id":"tools","status":"available","detail":"search order: PATH of the steward process","item_count":1,"duration_ms":991},{"id":"apps.registry","status":"available","detail":"3 uninstall keys, 2 shown in Programs and Features terms","item_count":2,"duration_ms":7},{"id":"wsl.distros","status":"available","detail":"1 distro(s), 1 running; none started","item_count":null,"duration_ms":36}]',
 '[{"id":"path.missing_entries","severity":"notice","summary":"1 search-path entr(ies) missing or unexpanded","items":["C:\\Users\\user\\.dotnet\\tools (missing)"]}]');
INSERT INTO components VALUES (1, 'tool:git:C:\Program Files\Git\cmd\git.exe', 'tool', 'git', '2.55.0.windows.3', 'tools', NULL, 'C:\Program Files\Git\cmd\git.exe', NULL, NULL);
INSERT INTO components VALUES (1, 'reg:HKLM:Git_is1', 'app', 'Git', '2.55.0.3', 'apps.registry', NULL, 'C:\Program Files\Git\', NULL, 'The Git Development Community');
INSERT INTO components VALUES (1, 'reg:HKLM32:7-Zip', 'app', '7-Zip 24.09 (x64)', '24.09', 'apps.registry', NULL, NULL, NULL, 'Igor Pavlov');

INSERT INTO scans VALUES (2, 'm1:wsl:Ubuntu-26.04', 1797449100000, 1061,
 '{"family":"linux","name":"Ubuntu 26.04.1 LTS","version":"26.04","build":null,"kernel":"Linux 6.18.58.1-microsoft-standard-WSL2","arch":"x86_64"}',
 '{"memory_available_bytes":null,"swap_total_bytes":null,"swap_used_bytes":null,"uptime_secs":null,"load_average":null,"disks":[{"mount":"/","fs":"/dev/sdd","total_bytes":1081101176832,"available_bytes":957879549952,"removable":false}],"wsl_vhdx_bytes":76603719680}',
 '[{"id":"os","status":"available","detail":null,"item_count":null,"duration_ms":217},{"id":"tools","status":"available","detail":"search order: non-login PATH, then known dirs","item_count":1,"duration_ms":530},{"id":"packages.dpkg","status":"available","detail":null,"item_count":2,"duration_ms":110},{"id":"packages.rpm","status":"available","detail":null,"item_count":1,"duration_ms":5},{"id":"packages.pacman","status":"available","detail":null,"item_count":1,"duration_ms":5},{"id":"packages.flatpak","status":"available","detail":null,"item_count":1,"duration_ms":5},{"id":"packages.snap","status":"available","detail":null,"item_count":1,"duration_ms":100},{"id":"apps.bundles","status":"available","detail":null,"item_count":1,"duration_ms":3},{"id":"wsl.distros","status":"unsupported","detail":"WSL is a Windows feature","item_count":null,"duration_ms":0}]',
 '[]');
INSERT INTO components VALUES (2, 'tool:node:/home/user/.nvm/versions/node/v22.23.4/bin/node', 'tool', 'node', '22.23.4', 'tools', 'nvm', '/home/user/.nvm/versions/node/v22.23.4/bin/node', NULL, NULL);
INSERT INTO components VALUES (2, 'dpkg:bash:amd64', 'package', 'bash', '5.3-2ubuntu1', 'packages.dpkg', NULL, NULL, NULL, NULL);
INSERT INTO components VALUES (2, 'dpkg:bsdutils:amd64', 'package', 'bsdutils', '1:2.41.3-3ubuntu2.4', 'packages.dpkg', NULL, NULL, NULL, NULL);
INSERT INTO components VALUES (2, 'rpm:bash:x86_64', 'package', 'bash', '5.2.32-1.fc41', 'packages.rpm', NULL, NULL, NULL, NULL);
INSERT INTO components VALUES (2, 'pacman:bash', 'package', 'bash', '5.2.037-1', 'packages.pacman', NULL, NULL, NULL, NULL);
INSERT INTO components VALUES (2, 'flatpak:org.mozilla.firefox//stable', 'package', 'org.mozilla.firefox', '133.0.3', 'packages.flatpak', NULL, NULL, NULL, 'remote flathub');
INSERT INTO components VALUES (2, 'snap:firefox', 'package', 'firefox', '133.0.3-1', 'packages.snap', NULL, NULL, NULL, 'mozilla');
INSERT INTO components VALUES (2, 'bundle:/Applications/Example.app', 'app', 'Example App', '2.4.1', 'apps.bundles', NULL, '/Applications/Example.app', NULL, NULL);

INSERT INTO scans VALUES (3, 'm1:host', 1797449900000, 1100,
 '{"family":"windows","name":"Windows 11 Pro","version":"26H2","build":"26300.10251","kernel":null,"arch":"x86_64"}',
 '{"memory_available_bytes":45000000000,"swap_total_bytes":4294967296,"swap_used_bytes":0,"uptime_secs":11900,"load_average":null,"disks":[{"mount":"C:\\","fs":"NTFS","total_bytes":1999240163328,"available_bytes":772000000000,"removable":false}],"wsl_vhdx_bytes":null}',
 '[{"id":"identity","status":"available","detail":null,"item_count":null,"duration_ms":0},{"id":"os","status":"available","detail":null,"item_count":null,"duration_ms":0},{"id":"tools","status":"available","detail":"search order: PATH of the steward process","item_count":1,"duration_ms":1001},{"id":"apps.registry","status":"available","detail":"3 uninstall keys, 2 shown in Programs and Features terms","item_count":2,"duration_ms":7},{"id":"wsl.distros","status":"available","detail":"1 distro(s), 1 running; none started","item_count":null,"duration_ms":38}]',
 '[]');
INSERT INTO components VALUES (3, 'tool:git:C:\Program Files\Git\cmd\git.exe', 'tool', 'git', '2.56.0.windows.1', 'tools', NULL, 'C:\Program Files\Git\cmd\git.exe', NULL, NULL);
INSERT INTO components VALUES (3, 'reg:HKLM:Git_is1', 'app', 'Git', '2.56.0.1', 'apps.registry', NULL, 'C:\Program Files\Git\', NULL, 'The Git Development Community');
INSERT INTO components VALUES (3, 'reg:HKLM32:7-Zip', 'app', '7-Zip 24.09 (x64)', '24.09', 'apps.registry', NULL, NULL, NULL, 'Igor Pavlov');

PRAGMA user_version = 1;
