INSERT INTO packages (
    id, repo_slug, filetype, version_major, version_minor, version_patch,
    version_is_prerelease, channel, provider, install_type, is_pinned, last_upgraded
) VALUES (
    'github:fixture/fixture-tool', 'fixture/fixture-tool', 'Archive', 1, 0, 0,
    0, 'Stable', 'Github', 'Release', 0, '2026-01-01T00:00:00Z'
);

INSERT INTO package_executables (package_id, path, name, position)
VALUES ('github:fixture/fixture-tool', 'fixture-tool', 'fixture-tool', 0);
