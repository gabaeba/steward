//! How secrets stay out of configuration snapshots (ADR-035), through the public interface of
//! `steward_core::config`. Every secret in here is made up.

#![allow(clippy::unwrap_used)] // Tests may panic on unexpected values.

use steward_core::config::{
    Encoding, Filtered, Format, KEY_FILE, LineEnds, MOSTLY_SECRETS, NOT_TEXT, again, has_gap,
    parts, read, refused_name, shown,
};

const TEXT: &str = "/home/user/.config/app/settings.conf";
const JSON: &str = "/home/user/.config/app/settings.json";
const SH: &str = "/home/user/.bashrc";
const FISH: &str = "/home/user/.config/fish/config.fish";
const PS: &str = r"C:\Users\user\Documents\PowerShell\profile.ps1";

/// Lines around a case, so that a file with one secret is not refused as mostly secrets.
const AROUND: &str = "alpha\nbeta\ngamma\ndelta\nepsilon\nzeta\neta\ntheta\n";

fn filtered(path: &str, text: &str) -> Filtered {
    read(path, text.as_bytes()).unwrap().1
}

/// What is kept of `text`, with harmless lines before and after it. Those after it must be there: a value that
/// never ends takes the rest of the file along.
fn kept(path: &str, text: &str) -> String {
    let out = cut_short(path, text);
    let end = out.rfind("alpha\nbeta");
    let end = end.unwrap_or_else(|| panic!("{text:?} takes the rest of the file: {out:?}"));
    out[..end].trim_end_matches('\n').to_string()
}

/// The same with whatever is left after it.
fn cut_short(path: &str, text: &str) -> String {
    let all = filtered(path, &format!("{AROUND}{text}\n{AROUND}{AROUND}"));
    let lines: Vec<String> = all.lines().iter().map(|l| shown(l)).collect();
    let lines = lines[8..].join("\n");
    let after = format!("\n{}", AROUND.trim_end());
    lines.strip_suffix(&after).unwrap_or(&lines).to_string()
}

/// Whether four characters of `secret` that stand together are in `text`.
fn rest_of(secret: &str, text: &str) -> bool {
    let chars: Vec<char> = secret.chars().collect();
    let mut parts = chars.windows(4).map(|w| w.iter().collect::<String>());
    parts.any(|p| text.contains(&p))
}

#[test]
fn files_that_hold_secrets_are_refused_by_name() {
    for path in [
        "/home/user/.env",
        "/home/user/app/.env.local",
        "/home/user/app/.envrc",
        "/home/user/app/prod.env",
        "/home/user/.npmrc",
        "/home/user/.netrc",
        r"C:\Users\user\_netrc",
        "/home/user/.pypirc",
        "/home/user/.git-credentials",
        "/home/user/.cargo/credentials.toml",
        r"C:\Users\user\Credentials.JSON",
        "/home/user/.aws/config",
        "/home/user/.aws/sso/cache/x.json",
        "/home/user/.kube/config",
        "/home/user/kubeconfig-prod.yaml",
        "/home/user/.docker/config.json",
        r"C:\Users\user\.docker\config.json",
        "/home/user/.ssh/id_ed25519",
        "/home/user/.ssh/id_ed25519.pub",
        "/home/user/.ssh/work",
        "/home/user/keys/id_rsa",
        "/home/user/server.pem",
        "/home/user/server.KEY",
        "/home/user/cert.pfx",
        "/home/user/putty.ppk",
        "/home/user/vault.kdbx",
        "/home/user/.gnupg/private-keys-v1.d/x.key",
        "/home/user/.gnupg/pubring.kbx",
        "/home/user/.config/gh/hosts.yml",
        "/home/user/.config/gcloud/properties",
        "/home/user/.config/rclone/rclone.conf",
        "/home/user/.bash_history",
        r"C:\Users\user\AppData\Roaming\Microsoft\Windows\PowerShell\PSReadLine\ConsoleHost_history.txt",
        "/home/user/.vault-token",
        "/home/user/secrets.yaml",
        "/home/user/infra/prod.tfvars",
        "/home/user/.pgpass",
        "/home/user/.npmrc.bak",
        "/home/user/.netrc~",
        "/home/user/server.key.bak.old",
        "/home/user/.docker/config.json.bak",
        "/home/user/infra/prod.auto.tfvars.json",
        "C:\\Users\\user\\AppData\\Roaming\\GitHub CLI\\hosts.yml",
        "C:\\Program Files\\nodejs\\etc\\npmrc",
        "C:\\Users\\user\\AppData\\Roaming\\FileZilla\\sitemanager.xml",
        "C:\\Users\\user\\AppData\\Roaming\\WinSCP.ini",
        "C:\\Users\\user\\AppData\\Roaming\\NuGet\\NuGet.Config",
        "/home/user/.config/sops/age/keys.txt",
        "/home/user/serviceAccountKey.json",
        "/home/user/.authinfo",
        "/home/user/.m2/settings.xml",
        "/home/user/.gradle/gradle.properties",
        "/home/user/.oci/config",
        "/etc/wireguard/wg0.conf",
        "/etc/NetworkManager/system-connections/home.nmconnection",
        "/home/user/.zhistory",
        "/home/user/.config/zsh/history",
        "/home/user/.ssh/config.d/id_rsa",
        "/home/user/.ssh/config.d/x.pem",
        "/home/user/.config/fish/fish_variables",
        "/home/user/.histfile",
        "/home/user/.zsh_sessions/x.history",
        "/home/user/gh-token.txt",
        "/etc/shadow",
    ] {
        assert!(refused_name(path), "{path}");
    }
    for path in [
        SH,
        FISH,
        PS,
        "/home/user/.gitconfig",
        "/home/user/.ssh/config",
        "/home/user/.gnupg/gpg-agent.conf",
        "/home/user/.config/gh/config.yml",
        "/home/user/.config/app/config.json",
        "/home/user/.config/karabiner/karabiner.json",
        "/home/user/.aerospace.toml",
        "/home/user/.config/environment.d/10-path.conf",
        "/etc/environment",
        "/etc/wsl.conf",
        r"C:\Users\user\.wslconfig",
        r"C:\Users\user\AppData\Local\Packages\Microsoft.WindowsTerminal_8wekyb3d8bbwe\LocalState\settings.json",
        "/home/user/.config/Code/User/keybindings.json",
        "/home/user/envoy.yaml",
        "/home/user/keyboard.conf",
        "/home/user/.config/nvim/lua/plugins/history.lua",
        "/home/user/.config/nvim/lua/tokenizer.lua",
        "/home/user/design-tokens.css",
        "/home/user/.config/i3/id_map.conf",
        "/etc/pam.d/passwd",
        "/home/user/.ssh/config.d/work",
        "/home/user/.bashrc.bak",
    ] {
        assert!(!refused_name(path), "{path}");
    }
}

/// Every place a secret hides in, in the files people have. The secret is the first of the pair.
#[test]
fn no_part_of_a_secret_is_kept() {
    let cases: &[(&str, &str, &str)] = &[
        // Behind a name, in every format.
        ("hunter2", TEXT, "password = hunter2"),
        ("hunter2", TEXT, "password hunter2"),
        ("hunter2", TEXT, "password: hunter2 # old"),
        ("hunter2", TEXT, "db_pass=hunter2"),
        ("hunter2", TEXT, "db.pwd: hunter2"),
        ("hunter2", TEXT, "requirepass \"hunter2\""),
        ("hunter2", TEXT, "set -g @api_token hunter2"),
        ("hunter2", TEXT, "set imap_pass = \"hunter2\""),
        ("hunter2", TEXT, "let g:gist_token = 'hunter2'"),
        ("hunter2", TEXT, "(setq my-api-key \"hunter2\")"),
        (
            "hunter2",
            TEXT,
            "machine example.org login me password hunter2",
        ),
        ("hunter2", TEXT, "Server=db;Uid=me;Pwd=hunter2;Encrypt=yes"),
        ("hunter2", TEXT, "# the old token: hunter2"),
        ("hunter2", TEXT, "// password hunter2"),
        ("hunter2", TEXT, "x = 1 # secret hunter2"),
        ("hunter2", TEXT, "senha=hunter2"),
        ("hunter2", TEXT, "<password>hunter2</password>"),
        ("hunter2", TEXT, "<add key=\"ApiKey\" value=\"hunter2\"/>"),
        (
            "hunter2",
            TEXT,
            "<key>ApiToken</key>\n<string>hunter2</string>",
        ),
        (":)hunter2", TEXT, "password: :)hunter2"),
        ("=hunter2", TEXT, "password==hunter2"),
        ("hunter2", JSON, r#""password": "hunter2","#),
        ("hunter2", JSON, r#"{"a": 1, "apiKey": "hunter2", "b": 2}"#),
        ("hunter2", JSON, r#""http.proxyAuthorization": "hunter2""#),
        ("hunter2", JSON, r#""env": { "GITHUB_TOKEN": "hunter2" }"#),
        ("hunter2", JSON, r#""args": ["--token", "hunter2"]"#),
        (
            "hunter2",
            JSON,
            "\"args\": [\n  \"--api-key\",\n  \"hunter2\"\n]",
        ),
        (
            "hunter2",
            JSON,
            r#"{ "name": "API_TOKEN", "value": "hunter2" }"#,
        ),
        (
            "hunter2",
            JSON,
            "\"name\": \"API_TOKEN\",\n\"value\": \"hunter2\"",
        ),
        ("hunter2", JSON, "\"token\":\n\"hunter2\""),
        (
            "hunter2",
            JSON,
            "\"secrets\": {\n  \"a\": \"x\",\n  \"b\": [\"hunter2\"]\n},\n\"c\": 1",
        ),
        // Git.
        (
            "hunter2",
            TEXT,
            "[http]\n\textraheader = AUTHORIZATION: basic hunter2",
        ),
        (
            "hunter2",
            TEXT,
            "\tinsteadOf = https://me:hunter2@example.org/",
        ),
        ("hunter2", TEXT, "url = https://hunter2@example.org/x.git"),
        (
            "hunter2",
            TEXT,
            "proxy = http://me:hun/hunter2@proxy.example:8080",
        ),
        ("hunter2", TEXT, "proxy = me:hunter2@proxy.example:8080"),
        (
            "hunter2",
            TEXT,
            "helper = \"!f() { echo password=hunter2; }; f\"",
        ),
        // Over several lines.
        ("hunter2", TEXT, "password = \"\"\"\nab\"c\nhunter2\n\"\"\""),
        ("hunter2", TEXT, "password = '''\nit's\nhunter2\n'''"),
        (
            "hunter2",
            TEXT,
            "password: |\n  first\n\n  hunter2\nnext: 1",
        ),
        ("hunter2", TEXT, "password: >-\n  hunter2"),
        ("hunter2", TEXT, "password:\n  hunter2"),
        ("hunter2", TEXT, "password:\nhunter2"),
        ("hunter2", TEXT, "password: first\n  hunter2"),
        ("hunter2", TEXT, "tokens:\n- first\n- hunter2"),
        ("hunter2", TEXT, "password = first \\\nhunter2"),
        ("hunter2", TEXT, "command = tool --token \\\n  hunter2"),
        ("hunter2", TEXT, "# token: \"first\n# hunter2\""),
        ("hunter2", TEXT, "token = \"first\\\"\nhunter2\""),
        // Shell.
        ("hunter2", SH, "export GITHUB_TOKEN=hunter2"),
        ("hunter2", SH, "export ACME_X=hunter2"),
        ("hunter2", SH, "ACME=hunter2 tool"),
        ("hunter2", SH, "export A=~/a ACME=hunter2"),
        ("hunter2", SH, "# export ACME=hunter2"),
        ("hunter2", SH, "if true; then ACME=hunter2; fi"),
        ("hunter2", SH, "alias t='ACME=hunter2 tool'"),
        ("hunter2", SH, "alias t='tool --token hunter2'"),
        ("hunter2", SH, "alias t='tool --token=hunter2'"),
        ("hunter2", SH, "alias t='curl -H \"X-Api-Key: hunter2\"'"),
        (
            "hunter2",
            SH,
            "alias t='curl -u me:hunter2 https://example.org'",
        ),
        (
            "hunter2",
            SH,
            "alias t='curl -sSu me:hunter2 https://example.org'",
        ),
        ("hunter2", SH, "alias t='mysql -uroot -phunter2'"),
        ("hunter2", SH, "alias t='sshpass -p hunter2 ssh x'"),
        ("hunter2", SH, "docker login -u me -p hunter2"),
        (
            "hunter2",
            SH,
            "echo hunter2 | docker login --password-stdin",
        ),
        ("hunter2", SH, "echo hunter2 | sudo -S true"),
        ("hunter2", SH, "ACME=\"first\nhunter2\""),
        ("hunter2", SH, "ACME=(\n  first\n  hunter2\n)"),
        ("hunter2", SH, "ACME=first\\\nhunter2"),
        ("hunter2", SH, "tool --token \\\n  hunter2"),
        ("hunter2", SH, "ACME=$(cat <<EOF\nhunter2\nEOF\n)"),
        ("hunter2", SH, "cat > ~/x <<'EOF'\nhunter2\nEOF"),
        ("hunter2", SH, "read -r ACME <<< hunter2"),
        ("hunter2", SH, "read -r ACME <<-EOF\n\thunter2\n\tEOF"),
        ("hunter2", SH, ": ${ACME:=hunter2}"),
        ("hunter2", SH, "x=${ACME:-hunter2}"),
        ("hunter2", SH, "x=${API_TOKEN:-hunter2}"),
        ("hunter2", SH, "ACME[one]=hunter2"),
        ("hunter2", SH, "ACME+=hunter2"),
        ("$hunter2", SH, "ACME='$hunter2'"),
        ("hunter2", FISH, "set -gx ACME hunter2"),
        ("hunter2", FISH, "set -gx ACME \"first\nhunter2\""),
        ("hunter2", FISH, "set -Ux API_TOKEN \"first\nhunter2\""),
        ("hunter2", "/home/user/.cshrc", "setenv ACME hunter2"),
        ("hunter2", "/home/user/notes.txt", "export ACME=hunter2"),
        ("hunter2", "/etc/environment", "ACME=\"hunter2\""),
        // PowerShell.
        ("hunter2", PS, "$env:GITHUB_TOKEN = \"hunter2\""),
        ("hunter2", PS, "$env:ACME = 'hunter2'"),
        ("hunter2", PS, "${env:ACME}='hunter2'"),
        ("hunter2", PS, "[string]$acme = 'hunter2'"),
        ("hunter2", PS, "if ($x) { $global:acme = 'hunter2' }"),
        ("hunter2", PS, "$acme = @'\nit's\nhunter2\n'@"),
        ("hunter2", PS, "$acme = @\"\nsay \"a\nhunter2\n\"@"),
        ("hunter2", PS, "$acme = @{\n  a = 'hunter2'\n}"),
        ("hunter2", PS, "$acme =\n  'hunter2'"),
        ("hunter2", PS, "Connect-Acme -Token `\n  hunter2"),
        (
            "hunter2",
            PS,
            "[Environment]::SetEnvironmentVariable('ACME', 'hunter2')",
        ),
        ("hunter2", PS, "Set-Item env:ACME 'hunter2'"),
        (
            "hunter2",
            PS,
            "ConvertTo-SecureString 'hunter2' -AsPlainText",
        ),
        ("hunter2", "/home/user/notes.txt", "$env:ACME = 'hunter2'"),
        // Found by a review: where values end, names and values apart, names, addresses, commands.
        ("hunter2", SH, "alias dc=\"ACME=hunter2 docker compose up\""),
        (
            "hunter2",
            SH,
            "alias t='curl -u me:hunter2 https://x' # it's",
        ),
        ("hunter2", "/home/user/start.cmd", "set \"ACME=hunter2\""),
        ("hunter2", TEXT, "Environment=\"API_TOKEN=hunter2==\""),
        ("hunter2", JSON, "\"a\": \"Server=x;Password=hunter2;\","),
        ("hunter2", SH, "export ACME=hunter2 # don't touch"),
        ("hunter2", PS, "$acme = 'hunter2' # don't"),
        (
            "hunter2",
            "/home/user/.vimrc",
            "let g:token = 'hunter2' \" it's old",
        ),
        ("hunter2", TEXT, "password = \"hunter2\" # the \"real one"),
        (
            "hunter2",
            SH,
            "alias dc=\"ACME=dev up\"\nexport DEPLOY=\"first\nhunter2\n\"",
        ),
        (
            "hunter2",
            SH,
            "export A=\"x\" # Bob's\nexport KEY='first\nhunter2\n'",
        ),
        ("hunter2", PS, "$env:ACME = \"D:\\my docs (hunter2)\\\""),
        ("hunter2", PS, "$acme = \"say `\"hi\nhunter2 x\""),
        ("hunter2", SH, "export ACME='back\\'\nexport B='hunter2'"),
        (
            "hunter2",
            "/home/user/init.el",
            "(setq my-tokens '(\"a\" \"hunter2\"))",
        ),
        (
            "hunter2",
            "/home/user/init.el",
            "(setq my-api-key\n      \"hunter2\")",
        ),
        (
            "hunter2",
            "/home/user/init.el",
            "(defvar my-token\n  \"hunter2\")",
        ),
        (
            "hunter2",
            SH,
            "TOKEN=\"$(cat <<EOF\nsay \"a\nhunter2\nEOF\n)\"",
        ),
        ("hunter2", SH, "ACME=$'it\\'s\nhunter2'"),
        ("hunter2", FISH, "set -gx ACME 'it\\'s\nhunter2'"),
        (
            "hunter2",
            TEXT,
            "- name: DB_PASSWORD\n  value: \"hunter2\"\n- name: x",
        ),
        (
            "hunter2",
            JSON,
            "\"name\": \"API_KEY\",\n\"type\": \"string\",\n\"value\": \"hunter2\"",
        ),
        (
            "hunter2",
            JSON,
            "\"value\": \"hunter2\",\n\"key\": \"Authorization\"",
        ),
        (
            "hunter2",
            JSON,
            "{ \"value\": \"hunter2\", \"name\": \"API_TOKEN\" }",
        ),
        ("hunter2", TEXT, "<add value=\"hunter2\" key=\"ApiKey\" />"),
        ("hunter2", TEXT, "<Pass>hunter2</Pass>"),
        (
            "hunter2",
            TEXT,
            "<Pass encoding=\"base64\">hunter2==</Pass>",
        ),
        ("hunter2", TEXT, "<entry key=\"pass\">hunter2</entry>"),
        ("hunter2", TEXT, "<password>\n hunter2\n</password>"),
        (
            "hunter2",
            TEXT,
            "<setting name=\"ApiKey\" serializeAs=\"String\">\n<value>hunter2</value>\n</setting>",
        ),
        (
            "hunter2",
            TEXT,
            "<key>FOO_TOKEN</key>\n<string>\nhunter2\n</string>",
        ),
        (
            "hunter2",
            TEXT,
            "[secrets]\nfoo = \"hunter2\"\n[other]\nx = 1",
        ),
        ("hunter2", TEXT, "[vpn-secrets]\nfoo=hunter2"),
        ("hunter2", TEXT, "\textraHeader = X-Foo: hunter2"),
        ("hunter2", TEXT, "PassWord = hunter2"),
        ("hunter2", TEXT, "pass_phrase = hunter2"),
        ("hunter2", TEXT, "x = !curl -u me:hunter2 https://x"),
        ("hunter2", TEXT, "z = \"!mysql -phunter2 db\""),
        ("hunter2", TEXT, "z = !sshpass -p hunter2 ssh x"),
        ("hunter2", TEXT, "openai_key = hunter2"),
        ("hunter2", JSON, "\"OPENAI_KEY\": \"hunter2\""),
        ("hunter2", TEXT, "PresharedKey = hunter2"),
        ("hunter2", TEXT, "wep-key0 = hunter2"),
        ("hunter2", TEXT, "dbpwd = hunter2"),
        ("hunter2", TEXT, "creds: hunter2"),
        ("hunter2", TEXT, "session_id = hunter2"),
        ("hunter2", TEXT, "bindpw hunter2"),
        ("hunter2", TEXT, "rootpw hunter2"),
        ("hunter2", TEXT, "SECRET_CODE = hunter2"),
        ("hunter2", TEXT, "secret_url = hunter2"),
        ("hunter2", JSON, "\"args\": [\"--key\", \"hunter2\"]"),
        ("hun,ter2zq9", TEXT, "postgres://me:hun,ter2zq9@host/db"),
        (
            "hun(ter'2zq9",
            TEXT,
            "x = postgres://me:hun(ter'2zq9@host/db",
        ),
        ("12/zq9x", TEXT, "postgres://me:12/zq9x@host/db"),
        ("hunter2", FISH, "set -gx EDITOR vim; set -gx ACME hunter2"),
        (
            "hunter2",
            FISH,
            "if not set -q XDG_X; set -gx ACME hunter2; end",
        ),
        (
            "hunter2",
            SH,
            "export ACME_CMD=\"/usr/bin/tool -k hunter2\"",
        ),
        (
            "hunter2",
            FISH,
            "set -gx ACME_OPTS /usr/bin/tool -k hunter2",
        ),
        ("hunter2", SH, "FZF_API=hunter2"),
        ("hunter2", SH, "HISTFOO=hunter2"),
        ("hunter2", SH, "ACME_ROOT=hunter2"),
        ("hunter2", PS, "$env:MY_PATH = 'hunter2'"),
        ("hunter2", SH, "ZSH_WAKATIME=hunter2"),
        ("hunter2", TEXT, "run = sqlcmd -S x -P hunter2"),
        ("hunter2", TEXT, "run = az login -u me -p hunter2"),
        ("hunter2", TEXT, "run = sqlplus me/hunter2@db"),
        ("hunter2", TEXT, "run = vault login hunter2"),
        ("hunter2", SH, "echo \"hunter2\" | sudo -kS true"),
        ("xK9#mP2$vL5@nQ8!", TEXT, "x = xK9#mP2$vL5@nQ8!"),
        ("q7&Zt!w2)Lp9^vXb4", JSON, "\"x\": \"q7&Zt!w2)Lp9^vXb4\""),
        (
            "LSj4q8LzHZHhMBe6y9v2Pw==",
            TEXT,
            "x = LSj4q8LzHZHhMBe6y9v2Pw==",
        ),
        // Found by the second look: excuses, strings that began further up, XML in one line, code.
        ("hunter2", TEXT, "storePassword=hunter2"),
        ("hunter2", TEXT, "keyStorePassword=\"hunter2\""),
        ("hunter2", TEXT, "provider_secret: hunter2"),
        ("hunter2", TEXT, "windowPassword = hunter2"),
        (
            "hunter2",
            "/home/user/.config/nvim/init.lua",
            "{ sep = '\\'', token = 'hunter2' }",
        ),
        (
            "hunter2",
            "/home/user/.config/x.js",
            "const re = /['\"]/, token = 'hunter2'",
        ),
        ("hunter2", JSON, "\"x\": \"Authorization: \" + \"hunter2\""),
        (
            "hunter2",
            TEXT,
            "<dict><key>Password</key><string>hunter2</string></dict>",
        ),
        (
            "hunter2",
            TEXT,
            "<property><name>fs.s3a.secret.key</name><value>hunter2</value></property>",
        ),
        (
            "hunter2",
            TEXT,
            "<name>fs.s3a.secret.key</name>\n<description>x</description>\n<value>hunter2</value>",
        ),
        (
            "hunter2",
            TEXT,
            "- name: spring.datasource.password\n  value: hunter2",
        ),
        (
            "hunter2",
            "/home/user/home.nix",
            "services.x.password = ''\n  hunter2\n'';",
        ),
        (
            "hunter2",
            "/home/user/.config/x.js",
            "const token = `first\nhunter2`;",
        ),
        (
            "hunter2",
            "/home/user/x.py",
            "password = f\"\"\"\nhunter2\n\"\"\"",
        ),
        ("hunter2", PS, "$a = \"first\" +\n  \"hunter2\""),
        ("hunter2", PS, "$c = 'a',\n  'hunter2'"),
        (
            "hunter2",
            "/home/user/.vimrc",
            "let g:api_token = 'first' .\n  \\ 'hunter2'",
        ),
        (
            "hunter2",
            "/home/user/.config/nvim/init.lua",
            "local token = \"first\" ..\n\"hunter2\"",
        ),
        (
            "hunter2",
            PS,
            "$b = @'   \nit's hunter2\nsay '@ hunter2\n'@",
        ),
        ("hunter2", TEXT, "# password: |\n#   hunter2"),
        ("hunter2", "/home/user/.zshrc.local", "ACME=hunter2"),
        ("hunter2", "/home/user/.bashrc.d/work", "ACME=hunter2"),
        ("hunter2", TEXT, "primaryKey = hunter2"),
        ("hunter2", TEXT, "default_key = hunter2"),
        ("hunter2", TEXT, "tokens = \"48392011hunter2\""),
        ("hunter2", TEXT, "PASSWORD_STORE_KEY = hunter2"),
        ("hunter2", TEXT, "wpa-psk hunter2"),
        (
            "hunter2",
            TEXT,
            "\"--password\",\n// the old one\n\"hunter2\"",
        ),
        (
            "hunter2",
            SH,
            "bash -c '\n  export DEPLOY=\"first\nhunter2\"\n'",
        ),
        ("hunter2", SH, "PS1='a\nb'\nACME=\"first\nhunter2\""),
        ("hunter2", SH, "cat <<'A B'\nhunter2\nA B"),
        // And by the third.
        (
            "hunter2",
            TEXT,
            "<string>--token</string>\n<string>hunter2</string>",
        ),
        ("hunter2", JSON, "\"encryptionKeys\": [\n  \"hunter2\"\n],"),
        ("hunter2", TEXT, "ssh_keys = [\n  \"hunter2\",\n]"),
        (
            "hunter2",
            JSON,
            "\"serviceKey\": {\n  \"a\": \"hunter2\"\n},",
        ),
        (
            "hunter2",
            "/home/user/profile.json",
            "\"tokens\": {\n    \"a\": \"hunter2\"\n  },",
        ),
        (
            "hunter2",
            "/home/user/environment.yml",
            "password: |\n  hunter2",
        ),
        (
            "hunter2",
            JSON,
            "\"name\": \"API_TOKEN\",\n\"id\": \"3\",\n\"value\": \"hunter2\"",
        ),
        (
            "hunter2",
            JSON,
            "\"value\": \"hunter2\",\n\"id\": \"3\",\n\"name\": \"API_TOKEN\"",
        ),
        (
            "hunter2",
            "/home/user/home.nix",
            "initExtra = ''\n  echo ''${HOME}\n'';\nservices.x.password = ''\n    hunter2\n  '';",
        ),
        (
            "hunter2",
            JSON,
            "\t\"tokens\":\n\t\t[\n\t\t\t\"hunter2\"\n\t\t],",
        ),
        ("hunter2", JSON, "\t\"password\":\n\t\t\"a:hunter2\","),
        ("hunter2", JSON, "\"tokens\":\n[\n  \"hunter2\"\n],"),
        // A name in a list has its value in the next line, a line that was switched off still has its own, and a quote
        // without an end hides nothing.
        (
            "hunter2",
            JSON,
            "\"args\": [\n  \"password\",\n  \"hunter2\"\n],",
        ),
        ("hunter2", PS, "# $env:ACME = 'hunter2'"),
        ("hunter2", SH, "echo it's\ncat <<EOF\nhunter2\nEOF"),
        // By its form, under a name that says nothing.
        (
            "9f86d081884c7d659a2feaa0c55ad015",
            TEXT,
            "x: 9f86d081884c7d659a2feaa0c55ad015",
        ),
        ("JBSWY3DPEHPK3PXP", TEXT, "x = JBSWY3DPEHPK3PXP"),
        ("k3v9x2m7q1z8w4t6", TEXT, "x = k3v9x2m7q1z8w4t6"),
        (
            "Zx8Qm2Lk5Vb7Nc1Wd4Rt6Yh9",
            TEXT,
            "url = https://hooks.example.org/s/T01/B02/Zx8Qm2Lk5Vb7Nc1Wd4Rt6Yh9",
        ),
        (
            "Zx8Qm2Lk5Vb7Nc1Wd4Rt",
            SH,
            "alias x='tool Zx8Qm2Lk5V\\\nb7Nc1Wd4Rt'",
        ),
        (
            "MIIEpAIBAAKCAQEAx",
            TEXT,
            "-----BEGIN RSA PRIVATE KEY-----\nMIIEpAIBAAKCAQEAx\nhunter2\n-----END RSA PRIVATE KEY-----",
        ),
        (
            "hunter2",
            JSON,
            r#""x": "-----BEGIN KEY-----\nhunter2\n-----END KEY-----""#,
        ),
    ];
    let mut bad = Vec::new();
    for (secret, path, text) in cases {
        let out = kept(path, text);
        if !out.contains("[left out]") || rest_of(secret, &out) {
            bad.push(format!("{text:?} gives {out:?}"));
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

/// Written in two parts, so that nothing that looks for secrets in a repository takes these for some.
#[test]
fn tokens_of_known_services_go_under_any_name() {
    for (start, rest) in [
        ("gh", "p_Zx8Qm2Lk5Vb7Nc1Wd4Rt6Yh9Jf3Gs0Pa"),
        ("glp", "at-Zx8Qm2Lk5Vb7Nc1W"),
        ("sk-", "ant-api03-Zx8Qm2Lk5Vb7"),
        ("AK", "IAQWERTYUIOPASDFGH"),
        ("ey", "JhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0In0"),
        ("wJalrXUtnF3MI/", "K7MDvNG/bPxRfiCY4m9QtUeLwZ"),
    ] {
        let token = format!("{start}{rest}");
        for (path, line) in [
            (TEXT, format!("x = {token}")),
            (JSON, format!("\"x\": \"{token}\",")),
            (SH, format!("alias x='tool {token} end'")),
        ] {
            let out = kept(path, &line);
            assert!(
                out.contains("[left out]") && !rest_of(&token, &out),
                "{out}"
            );
        }
    }
}

#[test]
fn a_shell_file_is_known_by_its_first_line() {
    for first in ["#!/bin/bash", "#!/usr/bin/env zsh", "#!/usr/bin/pwsh"] {
        let all = filtered(
            "/home/user/bin/start",
            &format!("{first}\n$x = 1\nACME=hunter2\n"),
        );
        assert!(has_gap(&all.lines()[2]), "{first}");
    }
}

/// Without an end in sight the rest of the file is part of the value.
#[test]
fn a_value_that_never_ends_takes_the_rest_along() {
    for (path, text) in [
        (TEXT, "password = \"never closed\nhunter2"),
        (TEXT, "x = -----BEGIN PGP MESSAGE-----\nhunter2"),
        (SH, "ACME='never closed\nhunter2"),
        (SH, "cat <<EOF\nhunter2"),
    ] {
        let out = cut_short(path, text);
        assert!(
            out.ends_with("[left out]") && !rest_of("hunter2", &out),
            "{out}"
        );
    }
}

/// What stands beside the secret stays, so that a snapshot still says what the line is about.
#[test]
fn what_stands_beside_a_secret_stays() {
    for (path, text, want) in [
        (TEXT, "password = hunter2", "password = [left out]"),
        (
            JSON,
            r#"  "apiKey": "hunter2","#,
            r#"  "apiKey": [left out]"#,
        ),
        (SH, "export ACME_X=hunter2", "export ACME_X=[left out]"),
        (
            SH,
            "export A=~/a ACME=hunter2",
            "export A=~/a ACME=[left out]",
        ),
        (PS, "$env:ACME = 'hunter2'", "$env:ACME = [left out]"),
        (FISH, "set -gx ACME hunter2", "set -gx ACME [left out]"),
        (
            SH,
            "cat > ~/x <<EOF\nhunter2\nEOF\nalias a=b",
            "cat > ~/x <<EOF[left out]\nalias a=b",
        ),
        (
            TEXT,
            "url = https://me:hunter2@example.org/x.git",
            "url = https://[left out]@example.org/x.git",
        ),
        (
            TEXT,
            "x = ghp_Zx8Qm2Lk5Vb7Nc1Wd4Rt6 # it",
            "x = [left out] # it",
        ),
        (
            TEXT,
            "password: |\n  hunter2\n  more\nnext: 1",
            "password: [left out]\nnext: 1",
        ),
        (TEXT, "password:\nnext: 1", "password:\nnext: 1"),
        (
            TEXT,
            "password = it's\nnext = 1",
            "password = [left out]\nnext = 1",
        ),
        (
            TEXT,
            "x = ghp_Zx8Qm2Lk5Vb7Nc1W=ghp_Zx8Qm2Lk5Vb7Nc1W \\\n  y\nnext",
            "x = [left out]\nnext",
        ),
        (
            JSON,
            "\"tokens\": [\n  \"hunter2\"\n],\n\"next\": 1",
            "\"tokens\": [left out]\n\"next\": 1",
        ),
        (
            SH,
            "tool a \\\n  --token b \\\n  c\nnext",
            "tool a \\\n  --token [left out]\nnext",
        ),
        (
            TEXT,
            "a\n-----BEGIN KEY-----\nx\n-----END KEY-----\nb",
            "a\n[left out]\nb",
        ),
        (SH, "ACME=\"a\nb\"\nalias a=b", "ACME=[left out]\nalias a=b"),
        (
            TEXT,
            "# it's the token: it's old\nnext = 1",
            "# it's the token: [left out]\nnext = 1",
        ),
    ] {
        assert_eq!(kept(path, text), want, "{text:?}");
    }
}

#[test]
fn harmless_lines_stay() {
    let mut bad = Vec::new();
    for (path, lines) in [
        (
            TEXT,
            &[
                "\tsigningkey = 3AA5C34371567BD2",
                "NumberOfPasswordPrompts 1",
                "compass = left",
                "wget = wget --user-agent=Mozilla",
                "link = mailto:me@example.org",
                "x = npm:react@18",
                "<password></password>",
                "public_key = abc",
                "hotkey = F5",
                "mod_key = super",
                "signingKey = 3AA5C34371567BD2",
                "monitor=DP-1,2560x1440@144,0x0,1",
                "set -g status-left \"#[fg=#1D2021,bg=#A89984,bold] #S \"",
                "map = \"Ctrl+Shift+F12,Alt+F4\"",
                "vim.handleKeys = { \"<C-d>\": true }",
                "\tsigningkey = ~/.ssh/id_ed25519.pub",
                "[credential]",
                "\thelper = manager",
                "credential.helper = manager",
                "[credential \"https://dev.azure.com\"]",
                "\tuseHttpPath = true",
                "\tpager = delta --line-numbers",
                "\tinsteadOf = https://github.com/",
                "\turl = git@github.com:user/project.git",
                "\turl = ssh://git@github.com/user/project.git",
                "url = http://localhost:8080/@user/x",
                "PasswordAuthentication no",
                "password_file = /run/keys/x",
                "AddKeysToAgent yes",
                "IdentityFile ~/.ssh/work",
                "max_tokens = 4096",
                "memory=8GB",
                "kernelCommandLine = cgroup_no_v1=all systemd.unified_cgroup_hierarchy=1",
                "font-family = \"CaskaydiaCove Nerd Font Mono\"",
                "alt-shift-1 = 'move-node-to-workspace 1'",
                "bindsym $mod+Shift+q kill",
                "exec-once = waybar & hyprpaper & dunst",
                "bind = SUPER SHIFT, 1, movetoworkspace, 1",
                "include = ~/.config/secret/git.conf",
                "target = x86_64-unknown-linux-gnu",
                "bg = #1e1e2e",
                "version = 1.100.1-rc.2",
                "x = EGL_DMA_BUF_PLANE0_FD_EXT",
                "x = glXCreateAssociatedContextAttribsAMD",
                "font = -misc-fixed-medium-r-normal--13-120-75-75-c-70-iso8859-1",
                "pinned = true",
                "auth sufficient pam_unix.so",
                "ignore = *.log, /target, node_modules/",
                "token = \"\"",
                "secrets = []",
                "sort: token\nvalue: dark",
                "- b:\n    password:\n- c: 1",
            ][..],
        ),
        (
            JSON,
            &[
                "\"http.proxyBypass\": [\"a\"],",
                "\"tokens\": 4096,",
                "\"contextTokens\": 128000,",
                "\"tokenBudget\": 5,",
                "\"toggleKey\": \"ctrl+shift+x\",",
                "\"pushToTalkKey\": \"F13\",",
                "\"link\": \"https://example.org/@user/x@1\",",
                "\"key\": \"ctrl+shift+alt+k\",",
                "\"keys\": [\"ctrl+k\", \"ctrl+s\"],",
                "\"from\": { \"key_code\": \"caps_lock\" },",
                "\"consumer_key_code\": \"play_or_pause\",",
                "\"guid\": \"{61c54bbd-c2c6-5271-96e7-009a87ff44bf}\",",
                "\"editor.tokenColorCustomizations\": {",
                "\"editor.semanticTokenColorCustomizations\": {},",
                "\"github.gitAuthentication\": true,",
                "\"extensions.autoUpdate\": \"onlySelectedExtensions\",",
                "\"terminal.integrated.fontFamily\": \"JetBrainsMono Nerd Font\",",
                "\"commandline\": \"%SystemRoot%\\\\System32\\\\WindowsPowerShell\\\\v1.0\\\\powershell.exe\",",
                "\"startingDirectory\": \"\\\\\\\\wsl.localhost\\\\Ubuntu-26.04\\\\home\\\\user\",",
                "\"schema\": \"https://aka.ms/terminal-profiles-schema\",",
                "\"files.exclude\": { \"**/.git\": true, \"**/node_modules\": true },",
                "\"modificationTime\": \"2026-12-23T10:33:21.123Z\",",
            ][..],
        ),
        (
            SH,
            &[
                "export HOMEBREW_NO_ANALYTICS=1",
                "read -s -p \"Password: \" pw",
                "echo \"Enter your password:\"",
                "alias k9='kubectl get secret'",
                "echo \"a << b\"",
                "alias b1=\"mysql x; mkdir -p ~/a\"",
                "7z a -tzip x.zip x",
                "export ACME_DOCS='/c/Program Files/x/y'",
                "FZF_DEFAULT_OPTS=\"--color=fg:#D0D0D0,bg:#1B1B1B,hl:#5F87AF --height 40%\"",
                "PROMPT='%F{#5FAFFF}%n%f@%F{#D7AF5F}%m%f '",
                "gen-password() { pwgen -s 32 1; }",
                "alias pw=pwgen",
                "alias ll='ls -alF --color=auto'",
                "alias gs='git status'",
                "alias -g G='| grep'",
                "shopt -s histappend",
                "HISTSIZE=100000",
                "export EDITOR=nvim",
                "export PATH=\"$HOME/.local/bin:/usr/local/bin:$PATH\"",
                "export GOPATH=$HOME/go",
                "export ACME_DATA=~/data",
                "export ACME_ON=true",
                "export ACME_OTHER=\"$ACME_DATA\"",
                "export ACME_NONE=",
                "export API_TOKEN=",
                "if [ -n \"$API_TOKEN\" ]; then",
                "PS1='\\[\\033[01;32m\\]\\u@\\h\\[\\033[00m\\]:\\w\\$ '",
                "    xterm-color|*-256color) color_prompt=yes;;",
                "if [ -f ~/.bash_aliases ]; then",
                "if [ \"$color_prompt\" = yes ]; then",
                "[ -s \"$NVM_DIR/nvm.sh\" ] && . \"$NVM_DIR/nvm.sh\"",
                "eval \"$(starship init bash)\"",
                "source <(kubectl completion bash)",
                "mkcd() { mkdir -p \"$1\" && cd \"$1\"; }",
                "set -o vi",
                "(set -x; cmake --build out)",
                "alias mysql-up='docker compose up -d'",
                "alias tok='az account get-access-token'",
                "docker run -p 8080:80 nginx",
            ][..],
        ),
        (
            "/home/user/.zshrc",
            &[
                "ZSH_THEME=\"robbyrussell\"",
                "plugins=(git zsh-autosuggestions)",
                "zstyle ':completion:*' matcher-list 'm:{a-z}={A-Za-z}'",
                "bindkey '^[[A' up-line-or-search",
                "typeset -g POWERLEVEL9K_DIR_FOREGROUND=31",
                "autoload -Uz compinit && compinit",
                "setopt HIST_IGNORE_DUPS SHARE_HISTORY",
            ][..],
        ),
        (
            FISH,
            &[
                "set -g fish_greeting",
                "set -gx EDITOR nvim",
                "set -gx PATH $HOME/.cargo/bin $PATH",
                "fish_add_path ~/.local/bin",
                "abbr -a gco git checkout",
                "if status is-interactive",
            ][..],
        ),
        (
            PS,
            &[
                "Write-Host \"Enter token: \"",
                "$env:DOCS = \"D:\\my docs\\\"",
                "$x = 1",
                "Set-PSReadLineOption -PredictionSource History -EditMode Windows",
                "Set-PSReadLineKeyHandler -Key Tab -Function MenuComplete",
                "Set-Alias ll Get-ChildItem",
                "Import-Module posh-git",
                "$env:PATH = \"$env:USERPROFILE\\bin;$env:PATH\"",
                "$ErrorActionPreference = 'Stop'",
                "$env:ACME_DATA = 'C:\\data\\acme'",
                "$acme = $true",
                "oh-my-posh init pwsh --config \"$env:POSH_THEMES_PATH\\x.omp.json\" | Invoke-Expression",
                "function which($name) { (Get-Command $name).Source }",
                "if ($host.Name -eq 'ConsoleHost') { Import-Module PSReadLine }",
            ][..],
        ),
    ] {
        for line in lines {
            let out = kept(path, line);
            if out != *line {
                bad.push(format!("{line:?} gives {out:?}"));
            }
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

/// Whole files as people have them, so that a value that takes too much of what stands around it shows. The
/// first is what a file has, the second what is kept.
#[test]
fn whole_files_keep_all_but_their_secrets() {
    for (path, text, want) in [
        (
            "/home/user/.config/app/config.yaml",
            "servers:\n  - name: db\n    password: hunter2\n    host: example.org\n    port: 5432\n  - password: hunter2\n    host: b\n\
             steps:\n  - name: Set token\n    run: |\n      echo hi\nenv:\n  - name: API_TOKEN\n    value: hunter2\n  - name: LEVEL\n    value: debug\n",
            "servers:\n  - name: db\n    password: [left out]\n    host: example.org\n    port: 5432\n  - password: [left out]\n    host: b\n\
             steps:\n  - name: Set token\n    run: |\n      echo hi\nenv:\n  - name: API_TOKEN\n    value: [left out]\n  - name: LEVEL\n    value: debug\n",
        ),
        (
            JSON,
            "{ \"token\": \"hunter2\",\n  // it's dark\n  \"theme\": \"dark\",\n  \"list\": [\n    1\n  ],\n  \"size\": 12\n}\n",
            "{ \"token\": [left out]\n  // it's dark\n  \"theme\": \"dark\",\n  \"list\": [\n    1\n  ],\n  \"size\": 12\n}\n",
        ),
        (
            "/home/user/app.config",
            "<appSettings>\n  <add key=\"Theme\" value=\"dark\"/>\n  <add key=\"ApiKey\" value=\"hunter2\"/>\n  <add key=\"Size\" value=\"12\"/>\n\
             </appSettings>\n<!-- replace <password> with yours -->\n<x>1</x>\n<y>2</y>\n",
            "<appSettings>\n  <add key=\"Theme\" value=\"dark\"/>\n  <add key=\"ApiKey[left out]\n  <add key=\"Size\" value=\"12\"/>\n\
             </appSettings>\n<!-- replace <password[left out]\n<x>1</x>\n<y>2</y>\n",
        ),
        (
            "/home/user/.ssh/config",
            "Host secret-server\n  HostName example.org\n  User me\n  IdentityFile ~/.ssh/work\n\nHost *\n  AddKeysToAgent yes\n",
            "Host secret-server\n  HostName example.org\n  User me\n  IdentityFile ~/.ssh/work\n\nHost *\n  AddKeysToAgent yes\n",
        ),
        (
            SH,
            "bash -c '\n  echo hi\n  LEVEL=debug tool'\nawk '\n  { s += $1 }\n  END { print \"it is \" s }\n'\nusage() {\n  echo \"tool\n  password is optional\"\n}\n\
             PROMPT_COMMAND='\n  history -a\n'\nalias a=b\nACME=hunter2 # it's old\nalias c=d\n",
            "bash -c '\n  echo hi\n  LEVEL=[left out]\nawk '\n  { s += $1 }\n  END { print \"it is \" s }\n'\nusage() {\n  echo \"tool\n  password [left out]\n}\n\
             PROMPT_COMMAND='\n  history -a\n'\nalias a=b\nACME=[left out]\nalias c=d\n",
        ),
        (
            PS,
            "<#\nThe password isn't needed\n#>\nImport-Module x\n$env:ACME = 'hunter2' # isn't it\nSet-Alias a b\n\
             function f {\n  Write-Host \"Enter token: \"\n}\nSet-Alias c d\n",
            "<#\nThe password [left out]\n#>\nImport-Module x\n$env:ACME = [left out]\nSet-Alias a b\n\
             function f {\n  Write-Host \"Enter token: \"\n}\nSet-Alias c d\n",
        ),
        (
            "/home/user/x.plist",
            "<dict>\n<key>Theme</key>\n<string>dark</string>\n<key>ApiToken</key>\n<string>hunter2</string>\n<key>Size</key>\n<string>12</string>\n</dict>\n",
            "<dict>\n<key>Theme</key>\n<string>dark</string>\n<key>ApiToken</key>[left out]\n<key>Size</key>\n<string>12</string>\n</dict>\n",
        ),
    ] {
        let lines: Vec<String> = filtered(path, text)
            .lines()
            .iter()
            .map(|l| shown(l))
            .collect();
        assert_eq!(lines.join("\n") + "\n", want, "{path}");
    }
}

/// A file of the largest size can be one line, or have a line that is all spaces. Each of these took minutes once.
#[test]
fn no_text_takes_long() {
    for path in [TEXT, SH, PS] {
        for unit in [
            " ",
            "key-",
            "https://a:b@",
            "auth ",
            "x=(\n",
            "\"token\": \"\", ",
            "a=b;",
            "<pass ",
        ] {
            let text = unit.repeat(40_000 / unit.len());
            let started = std::time::Instant::now();
            let _ = read(path, text.as_bytes());
            let took = started.elapsed();
            assert!(took.as_secs() < 3, "{unit:?} as {path}: {took:?}");
        }
    }
}

/// Neither the length, nor the first letters, nor whether two are equal.
#[test]
fn what_was_left_out_is_always_the_same() {
    for (path, make) in [
        (TEXT, (|s| format!("password = {s}")) as fn(&str) -> String),
        (TEXT, |s| {
            format!("password: |\n  {}", s.replace(' ', "\n  "))
        }),
        (TEXT, |s| {
            format!("url = https://me:{}@example.org", s.replace(' ', ""))
        }),
        (SH, |s| format!("ACME='{s}'")),
        (SH, |s| format!("cat <<EOF\n{}\nEOF", s.replace(' ', "\n"))),
        (PS, |s| format!("$acme = \"{s}\"")),
    ] {
        let one = kept(path, &make("x"));
        for other in ["y", "hunter2", "a much longer one of many words"] {
            assert_eq!(kept(path, &make(other)), one);
        }
    }
}

#[test]
fn a_file_of_secrets_is_refused_as_a_whole() {
    let refused = |path, text: &str| read(path, text.as_bytes()).map(|_| ()).unwrap_err();
    let key =
        "-----BEGIN OPENSSH PRIVATE KEY-----\nb3BlbnNzaC1rZXk\n-----END OPENSSH PRIVATE KEY-----\n";
    assert_eq!(refused(TEXT, key), MOSTLY_SECRETS);
    assert_eq!(
        refused(TEXT, "a = 1\ntoken = x\npassword = y\n\n\n\n"),
        MOSTLY_SECRETS
    );
    assert_eq!(refused(JSON, r#"{"token": "x"}"#), MOSTLY_SECRETS);
    assert_eq!(
        refused(TEXT, "PuTTY-User-Key-File-3: ssh-ed25519\na\nb\nc\nd"),
        KEY_FILE
    );
    // Half is not most, and values that only rule 3 leaves out are no sign of secrets.
    assert!(read(TEXT, b"a = 1\ntoken = x\n").is_ok());
    assert!(read(SH, b"A=x\nB=y\nC=z\n").is_ok());
}

#[test]
fn bytes_become_the_same_text_in_every_encoding() {
    let text = "a = é\r\n\r\nb = 漢 ─";
    let utf16 =
        |order: fn(u16) -> [u8; 2]| -> Vec<u8> { text.encode_utf16().flat_map(order).collect() };
    let (le, be) = (utf16(u16::to_le_bytes), utf16(u16::to_be_bytes));
    let with = |mark: &[u8], bytes: &[u8]| [mark, bytes].concat();
    for (bytes, encoding, byte_order_mark) in [
        (text.as_bytes().to_vec(), Encoding::Utf8, false),
        (with(b"\xEF\xBB\xBF", text.as_bytes()), Encoding::Utf8, true),
        (with(b"\xFF\xFE", &le), Encoding::Utf16Le, true),
        (with(b"\xFE\xFF", &be), Encoding::Utf16Be, true),
        (le, Encoding::Utf16Le, false),
        (be, Encoding::Utf16Be, false),
    ] {
        let (format, kept) = read(TEXT, &bytes).unwrap();
        let line_ends = LineEnds::Crlf;
        let want = Format {
            encoding,
            byte_order_mark,
            line_ends,
            last_line_ends: false,
        };
        assert_eq!(format, want);
        assert_eq!(kept.lines(), ["a = é", "", "b = 漢 ─"]);
    }
    for (text, line_ends, last_line_ends, lines) in [
        ("", LineEnds::None, true, 0),
        ("a", LineEnds::None, false, 1),
        ("\n", LineEnds::Lf, true, 1),
        ("a\nb\n", LineEnds::Lf, true, 2),
        ("a\r\nb", LineEnds::Crlf, false, 2),
        ("a\rb\r", LineEnds::Cr, true, 2),
        ("a\r\nb\n", LineEnds::Mixed, true, 2),
    ] {
        let (format, kept) = read(TEXT, text.as_bytes()).unwrap();
        assert_eq!(
            (format.line_ends, format.last_line_ends),
            (line_ends, last_line_ends),
            "{text:?}"
        );
        assert_eq!(kept.lines().len(), lines, "{text:?}");
        assert_eq!(again(TEXT, &kept.stored()), kept, "{text:?}");
    }
    let odd = [b"\xFF\xFE".as_slice(), b"a\0b"].concat();
    for bytes in [
        b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".as_slice(),
        b"caf\xE9",
        b"a\0b\0\0c",
        &odd,
    ] {
        assert_eq!(read(TEXT, bytes).unwrap_err(), NOT_TEXT, "{bytes:?}");
    }
}

/// A hidden character neither splits a name the filter looks for, nor stands for something left out.
#[test]
fn control_characters_go_before_the_filter_looks() {
    for hidden in ['\u{1b}', '\u{200b}', '\u{feff}'] {
        let out = kept(TEXT, &format!("pass{hidden}word = hunter2"));
        assert_eq!(out, "password = [left out]");
    }
    let all = filtered(TEXT, "a = \u{1}\u{202e}b\n");
    assert_eq!(all.lines(), ["a = b"]);
    assert!(all.gaps().is_empty());
}

#[test]
fn the_parts_of_a_line_tell_a_gap_from_the_same_words() {
    let all = filtered(TEXT, "a = [left out]\nb = 2\nurl = https://me:x@h/y\n");
    assert_eq!(all.gaps(), [3]);
    assert_eq!(parts(&all.lines()[0]), [Some("a = [left out]")]);
    assert_eq!(
        parts(&all.lines()[2]),
        [Some("url = https://"), None, Some("@h/y")]
    );
}

/// Text an earlier filter let through is filtered by the one of today.
#[test]
fn stored_text_is_filtered_again() {
    let old = "a = 1\npassword = hunter2\nurl = https://\u{1}@h token hunter2\n";
    let now = again(TEXT, old);
    let lines: Vec<String> = now.lines().iter().map(|l| shown(l)).collect();
    let want = [
        "a = 1",
        "password = [left out]",
        "url = https://[left out]@h token [left out]",
    ];
    assert_eq!(lines, want);
}

/// On its own result the filter changes nothing, and no text makes it panic: Rust would print it.
#[test]
fn the_filter_is_stable_on_any_text() {
    const PIECES: [&str; 64] = [
        "password",
        "token",
        "API_KEY",
        "auth",
        "pass",
        "x",
        "é",
        "漢",
        "=",
        " = ",
        ": ",
        ":",
        " ",
        " ",
        "\n",
        "\n",
        "\n",
        "\n  ",
        "\"",
        "'",
        "`",
        "\\",
        "\\\n",
        " `\n",
        "\"\"\"",
        "'''",
        "@\"\n",
        "\"@",
        "<<EOF",
        "<<<",
        "\nEOF\n",
        "{",
        "}",
        "[",
        "]",
        "(",
        ")",
        "$",
        "$env:",
        "${",
        "export ",
        "set -gx ",
        "alias ",
        "# ",
        "// ",
        "- ",
        "|\n",
        "https://",
        "me:x@h",
        "/",
        "-----BEGIN ",
        "-----END ",
        ",",
        ";",
        "true",
        "--token",
        "-p",
        "curl -u ",
        "mysql ",
        "ghp_Zx8Qm2Lk5Vb7Nc1W",
        "~/a",
        "Set-Item ",
        "9f86d081884c7d659a2feaa0",
        "\u{1b}",
    ];
    let mut seed = 0x2545_F491_4F6C_DD1Du64;
    let mut random = |n: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % n as u64) as usize
    };
    for round in 0..3_000 {
        let path = [TEXT, SH, PS, FISH][round % 4];
        let text: String = (0..1 + random(14)).map(|_| PIECES[random(64)]).collect();
        let text = format!("{AROUND}{text}\n{AROUND}{AROUND}");
        let Ok((_, once)) = read(path, text.as_bytes()) else {
            continue;
        };
        let twice = again(path, &once.stored());
        assert_eq!(once, twice, "{path}: {text:?}");
        assert!(once.lines().iter().all(|l| !l.contains('\n')));
        assert_eq!(
            once.gaps().is_empty(),
            !once.lines().iter().any(|l| has_gap(l))
        );
    }
}
