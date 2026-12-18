# Updater fixtures

All `synthesized` on 2026-12-18 with minisign 0.12 (Ubuntu 26.04's package), from a
throwaway key pair made for these tests. The secret keys were deleted; only the public
key and the signatures are here. No real release is signed by this key.

| File | Kind | How it was made |
|---|---|---|
| `test.pub` | synthesized | `minisign -G -p test.pub -s test.key -c "steward test key"` |
| `package.bin` | synthesized | `printf 'steward test package\n'`: the bytes every signature here covers |
| `good.minisig` | synthesized | `minisign -S -s test.key -m package.bin -t "file:steward_0.2.0_x64-setup.exe"` |
| `other-format.minisig` | synthesized | the same with `-t "file:steward_0.2.0_x64_en-US.msi"` |
| `other-version.minisig` | synthesized | the same with `-t "file:steward_0.1.9_x64-setup.exe"` |
| `default-comment.minisig` | synthesized | the same without `-t`: minisign's own comment (`timestamp:... file:package.bin hashed`) |
| `legacy.minisig` | synthesized | the same as `good.minisig` with `-l`: a legacy signature over the bytes, not their hash |
| `other-key.minisig` | synthesized | the same as `good.minisig`, by a second throwaway key whose public key is not kept |

The password was given on standard input (`printf 'pw\npw\n' | minisign -G -f ...`,
`printf 'pw\n' | minisign -S ...`).
