import tempfile
import threading
import unittest
from pathlib import Path

from ops.lease_store import LeaseConflict, LeaseStore


class LeaseStoreTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.path = str(Path(self.tmp.name) / "leases.sqlite3")
        self.store = LeaseStore(self.path)

    def tearDown(self):
        self.tmp.cleanup()

    def test_reserve_and_idempotent_retry(self):
        a = self.store.reserve("github", "run-1", 2, 4, now=1000)
        b = self.store.reserve("github", "run-1", 2, 4, now=1001)
        self.assertEqual(a.lease_id, b.lease_id)
        self.assertEqual(self.store.active_reserved("github", now=1001), 2)

    def test_capacity_limit_is_enforced(self):
        self.assertIsNotNone(self.store.reserve("github", "run-1", 3, 4, now=1000))
        self.assertIsNone(self.store.reserve("github", "run-2", 2, 4, now=1000))

    def test_release_frees_capacity(self):
        a = self.store.reserve("github", "run-1", 2, 2, now=1000)
        self.assertTrue(self.store.release(a.lease_id, now=1010))
        self.assertEqual(self.store.active_reserved("github", now=1011), 0)
        self.assertIsNotNone(self.store.reserve("github", "run-2", 2, 2, now=1011))

    def test_expired_lease_does_not_consume_capacity(self):
        self.store.reserve("github", "run-1", 2, 2, ttl_seconds=30, now=1000)
        self.assertIsNotNone(self.store.reserve("github", "run-2", 2, 2, now=1031))

    def test_workflow_cannot_change_provider_after_reservation(self):
        self.store.reserve("blacksmith", "run-1", 1, 2, now=1000)
        with self.assertRaises(LeaseConflict):
            self.store.reserve("github", "run-1", 1, 2, now=1001)

    def test_concurrent_reservations_cannot_oversubscribe(self):
        results = []
        lock = threading.Lock()
        barrier = threading.Barrier(8)
        def worker(n):
            barrier.wait()
            result = LeaseStore(self.path).reserve("github", f"run-{n}", 1, 3, now=1000)
            with lock:
                results.append(result)
        threads = [threading.Thread(target=worker, args=(n,)) for n in range(8)]
        for thread in threads: thread.start()
        for thread in threads: thread.join()
        self.assertEqual(sum(value is not None for value in results), 3)
        self.assertEqual(self.store.active_reserved("github", now=1000), 3)


if __name__ == "__main__":
    unittest.main()
