SELECT
    (SELECT count(*) FROM ingestion.tcp_decode_revisions),
    (SELECT count(*) FROM ingestion.tcp_decode_publications),
    (SELECT alarm_active FROM ingestion.tcp_bench_alarm);
