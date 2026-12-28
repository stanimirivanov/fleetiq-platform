import unittest

from budget import Ledger, Observation, Record


class RecoveryBudgetTests(unittest.TestCase):
    def test_receipt_requires_exact_durable_custody_and_effects(self):
        item = Record(('e', 412, 1129), 'evt', b'original', b'stable', 'accepted', 1, 0)
        ledger = Ledger([item])
        ledger.connect()
        ledger.sent(item.key, 100, 25)
        with self.assertRaisesRegex(SystemExit, 'custody'):
            ledger.confirm(item.key, 101, None, 18)
        with self.assertRaisesRegex(SystemExit, 'custody'):
            ledger.confirm(item.key, 102, Observation('accepted', b'other', 1, 0), 18)
        ledger.confirm(item.key, 103, Observation('accepted', b'stable', 1, 0), 18)
        with self.assertRaisesRegex(SystemExit, 'duplicate'):
            ledger.confirm(item.key, 104, Observation('accepted', b'stable', 1, 0), 18)
        self.assertEqual(ledger.report(105)['confirmed'], 1)

    def test_retry_does_not_restart_the_budget_and_broker_loss_is_not_device_drop(self):
        item = Record(('t', 412, 1), 'tlm/hist', b'original', b'stable', 'accepted', 0, 11)
        ledger = Ledger([item])
        ledger.connect()
        ledger.sent(item.key, 0, 25)
        ledger.disconnect(10)
        ledger.connect()
        ledger.sent(item.key, 119, 25)
        ledger.confirm(item.key, 122, Observation('accepted', b'stable', 0, 11), 18)
        report = ledger.report(123)
        self.assertEqual((report['confirmed'], report['dropped'], report['outstanding']), (1, 0, 0))
        self.assertEqual(report['deadline_misses'], 1)
        self.assertEqual(report['connection_timeouts'], 0)
        self.assertEqual(report['records'][0]['connection_timers'], [
            {'connection': 1, 'elapsed_s': 10, 'ended_by': 'disconnect', 'timeout': False},
            {'connection': 2, 'elapsed_s': 3, 'ended_by': 'receipt', 'timeout': False}])
        self.assertEqual(report['retry_amplification'], 2)

    def test_unsettled_or_unexpected_effects_prevent_success(self):
        item = Record(('e', 412, 1129), 'evt', b'original', b'stable', 'accepted', 1, 0)
        ledger = Ledger([item])
        ledger.connect()
        ledger.sent(item.key, 1, 25)
        self.assertEqual(ledger.report(122)['outstanding'], 1)
        with self.assertRaisesRegex(SystemExit, 'reconcile'):
            ledger.reconcile({item.key: Observation('accepted', b'stable', 2, 0)})

    def test_partial_advisory_samples_do_not_invalidate_complete_device_evidence(self):
        first = Record(('e', 412, 1129), 'evt', b'original', b'stable', 'accepted', 1, 0)
        last = Record(('t', 412, 1), 'recover', b'wrapped', b'damaged', 'quarantined', 0, 0)
        ledger = Ledger([first, last])
        ledger.connect()
        accepted = Observation('accepted', b'stable', 1, 0)
        quarantined = Observation('quarantined', b'damaged', 0, 0)
        for item, disposition in ((first, accepted), (last, quarantined)):
            ledger.sent(item.key, 100, 25)
            ledger.puback(item.key)
            ledger.confirm(item.key, 101, disposition, 55)
        ledger.reconcile({first.key: accepted, last.key: quarantined})
        report = ledger.advisory_timings([(last.key, 'quarantined', 12)])
        self.assertEqual(report, {'samples': [{'ring': 't', 'boot': 412, 'sequence': 1,
                                               'outcome': 'quarantined', 'latency_ms': 12}],
                                  'missing_confirmed': 1, 'missing_receipt_samples': 1})
        with self.assertRaisesRegex(SystemExit, 'disagrees'):
            ledger.advisory_timings([(last.key, 'accepted', 12)])
        with self.assertRaisesRegex(SystemExit, 'unexpected'):
            ledger.advisory_timings([(first.key, 'accepted', 1), (first.key, 'accepted', 2)])

    def test_traffic_counts_application_mqtt_bytes_in_each_direction(self):
        class Peer:
            def sendall(self, data):
                self.sent = data

            def recv(self, size):
                return b'\x40\x02\0\x02'[:size]

        from budget import WireSocket, packet_size
        traffic = {'sent_bytes': 0, 'received_bytes': 0}
        socket = WireSocket(Peer(), traffic)
        socket.sendall(b'\xc0\0')
        self.assertEqual(socket.recv(4), b'\x40\x02\0\x02')
        self.assertEqual(traffic, {'sent_bytes': 2, 'received_bytes': 4})
        self.assertEqual(packet_size(128), 131)

    def test_expired_connection_remains_a_timeout_after_reconnect_and_receipt(self):
        item = Record(('t', 412, 1), 'tlm/hist', b'original', b'stable', 'accepted', 0, 11)
        ledger = Ledger([item])
        ledger.connect()
        ledger.sent(item.key, 0, 25)
        ledger.disconnect(120)
        ledger.connect()
        ledger.confirm(item.key, 122, Observation('accepted', b'stable', 0, 11), 18)
        report = ledger.report(123)
        self.assertEqual(report['connection_timeouts'], 1)
        self.assertEqual(report['deadline_misses'], 1)
        self.assertEqual(report['records'][0]['connection_timers'], [
            {'connection': 1, 'elapsed_s': 120, 'ended_by': 'disconnect', 'timeout': True}])

    def test_inflight_limit_and_lost_event_receipt_survive_reconnect(self):
        event = Record(('e', 412, 1129), 'evt', b'original', b'stable', 'accepted', 1, 0)
        telemetry = Record(('t', 412, 1), 'tlm/hist', b'original', b'stable', 'accepted', 0, 11)
        ledger = Ledger([event, telemetry])
        ledger.connect()
        ledger.sent(event.key, 0, 25)
        with self.assertRaisesRegex(SystemExit, 'one publication in flight'):
            ledger.sent(telemetry.key, 1, 25)
        ledger.puback(event.key)
        custody = Observation('accepted', b'stable', 1, 0)
        ledger.lose_receipt(event.key, 2, custody, 55)
        self.assertEqual(ledger.report(2)['outstanding'], 2)
        ledger.disconnect(3)
        ledger.connect()
        ledger.sent(event.key, 4, 25)
        ledger.puback(event.key)
        ledger.confirm(event.key, 5, custody, 55)
        self.assertEqual(ledger.report(5)['lost_receipt_mqtt_bytes'], 55)
        samples = [(event.key, 'accepted', 1), (event.key, 'accepted', 2)]
        self.assertEqual(ledger.advisory_timings(samples)['missing_receipt_samples'], 0)
        with self.assertRaisesRegex(SystemExit, 'unexpected'):
            ledger.advisory_timings(samples + [samples[0]])
