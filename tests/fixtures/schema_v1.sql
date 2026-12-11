CREATE TABLE database_metadata (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
) STRICT;

CREATE TABLE categories (
    id INTEGER PRIMARY KEY,
    name TEXT NOT NULL COLLATE NOCASE,
    description TEXT NOT NULL DEFAULT '',
    color_index INTEGER NOT NULL CHECK (color_index >= 0),
    balance_effect INTEGER NOT NULL DEFAULT 0 CHECK (balance_effect BETWEEN -1 AND 1),
    archived_at_utc TEXT,
    sort_order INTEGER NOT NULL DEFAULT 0 CHECK (sort_order >= 0)
) STRICT;

CREATE UNIQUE INDEX categories_active_name_unique
    ON categories(name)
    WHERE archived_at_utc IS NULL;
CREATE INDEX categories_active_order_index
    ON categories(archived_at_utc, sort_order, id);

INSERT INTO categories (
    id, name, description, color_index, balance_effect, archived_at_utc, sort_order
) VALUES (0, 'idle', '', 0, 0, NULL, 0);

CREATE TABLE sessions (
    id INTEGER PRIMARY KEY,
    stable_id TEXT NOT NULL UNIQUE,
    category_id INTEGER NOT NULL,
    description TEXT NOT NULL DEFAULT '',
    started_at_utc TEXT NOT NULL,
    ended_at_utc TEXT NOT NULL,
    operational_day TEXT NOT NULL,
    elapsed_seconds INTEGER NOT NULL CHECK (elapsed_seconds > 0),
    source TEXT NOT NULL DEFAULT 'runtime',
    boundary_utc_offset_seconds INTEGER
        CHECK (boundary_utc_offset_seconds BETWEEN -86399 AND 86399),
    boundary_start_minutes INTEGER
        CHECK (boundary_start_minutes BETWEEN 0 AND 1439),
    FOREIGN KEY (category_id) REFERENCES categories(id)
        ON UPDATE RESTRICT
        ON DELETE RESTRICT,
    CHECK ((boundary_utc_offset_seconds IS NULL) = (boundary_start_minutes IS NULL))
) STRICT;

CREATE INDEX sessions_operational_day_index
    ON sessions(operational_day, started_at_utc);
CREATE INDEX sessions_category_index
    ON sessions(category_id, started_at_utc);

CREATE TRIGGER sessions_temporal_insert_guard
BEFORE INSERT ON sessions
WHEN NEW.elapsed_seconds <= 0
   OR ((NEW.boundary_utc_offset_seconds IS NULL) != (NEW.boundary_start_minutes IS NULL))
BEGIN
    SELECT RAISE(ABORT, 'completed sessions require positive elapsed time and complete boundary provenance');
END;

CREATE TRIGGER sessions_temporal_update_guard
BEFORE UPDATE OF elapsed_seconds, boundary_utc_offset_seconds, boundary_start_minutes ON sessions
WHEN NEW.elapsed_seconds <= 0
   OR ((NEW.boundary_utc_offset_seconds IS NULL) != (NEW.boundary_start_minutes IS NULL))
BEGIN
    SELECT RAISE(ABORT, 'completed sessions require positive elapsed time and complete boundary provenance');
END;

CREATE TABLE active_session (
    singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
    stable_id TEXT NOT NULL UNIQUE,
    category_id INTEGER NOT NULL,
    description TEXT NOT NULL DEFAULT '',
    started_at_utc TEXT NOT NULL,
    recovery_kind TEXT NOT NULL DEFAULT 'live'
        CHECK (recovery_kind IN ('live', 'detached', 'recovered')),
    FOREIGN KEY (category_id) REFERENCES categories(id)
        ON UPDATE RESTRICT
        ON DELETE RESTRICT
) STRICT;

CREATE TABLE runtime_checkpoint (
    singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
    status TEXT NOT NULL
        CHECK (status IN ('pending', 'recovering', 'committed', 'quarantined')),
    detached_at_utc TEXT NOT NULL,
    simulation_time_utc TEXT NOT NULL,
    active_session_stable_id TEXT,
    payload_json TEXT NOT NULL
) STRICT;

CREATE TABLE sand_state (
    singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
    formation_id TEXT NOT NULL,
    quantum_seconds INTEGER NOT NULL CHECK (quantum_seconds > 0),
    grid_width INTEGER NOT NULL CHECK (grid_width >= 0),
    grid_height INTEGER NOT NULL CHECK (grid_height >= 0),
    payload_json TEXT NOT NULL,
    updated_at_utc TEXT NOT NULL
) STRICT;

CREATE TABLE sand_snapshots (
    id INTEGER PRIMARY KEY,
    formation_id TEXT NOT NULL,
    snapshot_kind TEXT NOT NULL
        CHECK (snapshot_kind IN (
            'daily', 'daily-contribution', 'manual', 'formation_end', 'recovery'
        )),
    operational_day TEXT,
    quantum_seconds INTEGER NOT NULL CHECK (quantum_seconds > 0),
    payload_json TEXT NOT NULL,
    captured_at_utc TEXT NOT NULL
) STRICT;

CREATE INDEX sand_snapshots_formation_index
    ON sand_snapshots(formation_id, captured_at_utc);

CREATE TABLE category_tags (
    category_id INTEGER NOT NULL,
    ordinal INTEGER NOT NULL CHECK (ordinal >= 0),
    tag TEXT NOT NULL CHECK (length(trim(tag)) > 0),
    PRIMARY KEY (category_id, ordinal),
    UNIQUE (category_id, tag),
    FOREIGN KEY (category_id) REFERENCES categories(id)
        ON UPDATE RESTRICT
        ON DELETE CASCADE
) STRICT;

CREATE TABLE runtime_transitions (
    operation_id TEXT PRIMARY KEY,
    operation_kind TEXT NOT NULL
        CHECK (operation_kind IN ('finish', 'switch', 'reset')),
    expected_active_stable_id TEXT NOT NULL,
    resulting_active_stable_id TEXT,
    completed_session_id INTEGER,
    elapsed_seconds INTEGER NOT NULL CHECK (elapsed_seconds >= 0),
    source TEXT NOT NULL,
    applied_at_utc TEXT NOT NULL,
    acknowledged_at_utc TEXT,
    FOREIGN KEY (completed_session_id) REFERENCES sessions(id)
        ON UPDATE RESTRICT
        ON DELETE SET NULL
) STRICT;

CREATE INDEX runtime_transitions_unacknowledged_index
    ON runtime_transitions(operation_kind, source, acknowledged_at_utc, applied_at_utc);
CREATE INDEX runtime_transitions_expected_active_index
    ON runtime_transitions(expected_active_stable_id, applied_at_utc);

PRAGMA user_version = 1;
