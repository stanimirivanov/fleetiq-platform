SELECT
    (SELECT count(*) FROM ingestion.tcp_record_copies),
    (SELECT count(*) FROM ingestion.tcp_pending_interpretations),
    (SELECT count(*) FROM ingestion.tcp_quarantine_alerts);
