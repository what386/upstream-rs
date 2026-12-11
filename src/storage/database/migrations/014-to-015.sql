ALTER TABLE package_executables ADD COLUMN position INTEGER CHECK (position >= 0);
PRAGMA user_version = 15;
