SELECT
    (SELECT count(*) FROM ingestion.accepted_messages),
    (SELECT count(*) FROM ingestion.decoded_message_results),
    (SELECT count(*) FROM ingestion.decoded_observations),
    (SELECT count(*) FROM history.semantic_work),
    (SELECT count(*) FROM ingestion.tcp_signal_projections);
