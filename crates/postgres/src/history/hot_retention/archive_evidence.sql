SELECT EXISTS (
        SELECT 1
        FROM history.archive_jobs
        WHERE tenant_id = $1
            AND job_id = $2
            AND object_sha256 = sha256 ($3::bytea)
            AND object_bytes = octet_length($3::bytea))
