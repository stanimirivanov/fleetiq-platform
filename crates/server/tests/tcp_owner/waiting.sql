SELECT EXISTS (
    SELECT 1 FROM pg_locks WHERE relation = $1::text::regclass AND NOT granted
);
