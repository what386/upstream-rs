CREATE TABLE IF NOT EXISTS packages (
    id TEXT PRIMARY KEY NOT NULL,
    repo_slug TEXT NOT NULL,
    filetype TEXT NOT NULL CHECK (
        filetype IN (
            'AppImage',
            'Archive',
            'Compressed',
            'Binary',
            'WinExe',
            'Checksum',
            'Auto'
        )
    ),
    version_major INTEGER NOT NULL CHECK (version_major >= 0),
    version_minor INTEGER NOT NULL CHECK (version_minor >= 0),
    version_patch INTEGER NOT NULL CHECK (version_patch >= 0),
    version_is_prerelease INTEGER NOT NULL CHECK (version_is_prerelease IN (0, 1)),
    version_kind TEXT NOT NULL DEFAULT 'Semver' CHECK (
        version_kind IN ('Unknown', 'Semver', 'Datetime')
    ),
    version_value TEXT,
    release_tag TEXT,
    release_published_at TEXT,
    version_tag_template TEXT,
    channel TEXT NOT NULL CHECK (channel IN ('Stable', 'Preview', 'Nightly')),
    provider TEXT NOT NULL CHECK (
        provider IN ('Github', 'Gitlab', 'Gitea', 'WebScraper', 'Direct', 'AppImageHub', 'CratesIo')
    ),
    base_url TEXT,
    install_type TEXT NOT NULL CHECK (install_type IN ('Release', 'Build')),
    build_branch TEXT,
    build_commit TEXT,
    build_profile TEXT,
    tag_pattern TEXT,
    is_pinned INTEGER NOT NULL CHECK (is_pinned IN (0, 1)),
    icon_path TEXT,
    install_path TEXT,
    last_upgraded TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS patterns (
    package_id TEXT NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('match', 'exclude')),
    position INTEGER NOT NULL CHECK (position >= 0),
    pattern TEXT NOT NULL,
    PRIMARY KEY (package_id, kind, position),
    FOREIGN KEY (package_id) REFERENCES packages(id) ON DELETE CASCADE ON UPDATE CASCADE
);

CREATE INDEX IF NOT EXISTS idx_patterns_package_kind_position
    ON patterns(package_id, kind, position);

CREATE TABLE IF NOT EXISTS path_entries (
    package_id TEXT PRIMARY KEY NOT NULL,
    path TEXT NOT NULL,
    position INTEGER NOT NULL,
    FOREIGN KEY (package_id) REFERENCES packages(id) ON DELETE CASCADE ON UPDATE CASCADE
);

CREATE INDEX IF NOT EXISTS idx_path_entries_position
    ON path_entries(position);

CREATE TABLE IF NOT EXISTS package_settings (
    package_id TEXT PRIMARY KEY NOT NULL,
    desktop_launch_options TEXT,
    trust_mode TEXT CHECK (
        trust_mode IS NULL OR trust_mode IN (
            'None',
            'BestEffort',
            'Checksum',
            'Signature',
            'All'
        )
    ),
    FOREIGN KEY (package_id) REFERENCES packages(id) ON DELETE CASCADE ON UPDATE CASCADE
);

CREATE TABLE IF NOT EXISTS package_executables (
    package_id TEXT NOT NULL,
    path TEXT NOT NULL,
    name TEXT NOT NULL UNIQUE,
    position INTEGER CHECK (position >= 0),
    PRIMARY KEY (package_id, path, name),
    FOREIGN KEY (package_id) REFERENCES packages(id) ON DELETE CASCADE ON UPDATE CASCADE
);

CREATE INDEX IF NOT EXISTS idx_package_executables_package
    ON package_executables(package_id, name);
