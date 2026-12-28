import unittest

from budget import Ledger, Observation, Record


class RecoveryBudgetTests(unittest.TestCase):
    def test_receipt_requires_exact_durable_custody_and_effects(self):
        item = Record(('e', 412, 1129), 'evt', b'original', b'stable', 'accepted', 1, 0)
        ledger = Ledger([item])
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
        ledger.sent(item.key, 1, 25)
        ledger.sent(item.key, 119, 25)
        ledger.confirm(item.key, 122, Observation('accepted', b'stable', 0, 11), 18)
        report = ledger.report(123)
        self.assertEqual((report['confirmed'], report['dropped'], report['outstanding']), (1, 0, 0))
        self.assertEqual(report['deadline_misses'], 1)
        self.assertEqual(report['retry_amplification'], 2)

    def test_unsettled_or_unexpected_effects_prevent_success(self):
        item = Record(('e', 412, 1129), 'evt', b'original', b'stable', 'accepted', 1, 0)
        ledger = Ledger([item])
        ledger.sent(item.key, 1, 25)
        self.assertEqual(ledger.report(122)['outstanding'], 1)
        with self.assertRaisesRegex(SystemExit, 'reconcile'):
            ledger.reconcile({item.key: Observation('accepted', b'stable', 2, 0)})
