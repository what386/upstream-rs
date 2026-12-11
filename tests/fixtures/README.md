# Test fixtures

Sample files shared by tests.

- Keep files small and test results repeatable.
- Name files after what they test.
- Use a subdirectory when filenames or the directory layout matter to the test.
- Generate large binaries when possible instead of checking them in.
- For generated files, put the command to recreate them in the nearest README.

Recreate the standalone XZ fixture from the repository root with
`python3 -c 'import lzma; from pathlib import Path; Path("tests/fixtures/compression/archives/hello.xz").write_bytes(lzma.compress(b"hello-xz"))'`.
