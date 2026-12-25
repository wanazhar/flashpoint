"""Deterministic checks for the optional performance gate."""

import unittest

from scale import compare


def report(ms):
    return {"settings": {"sizes": [100]}, "milliseconds": {
        "100/rank_1": {"median": ms},
        "100/first_list": {"median": ms * 2},
        "scan/main/rg": {"median": ms * 2},
    }}


class RegressionGate(unittest.TestCase):
    def test_boundary_and_reference_exclusions(self):
        self.assertEqual(compare(report(125), report(100), 1.25), [])
        self.assertEqual(compare(report(130), report(100), 1.25),
                         ["100/rank_1 took 1.30x baseline"])

    def test_reject_different_workloads(self):
        other = report(100)
        other["settings"]["sizes"] = [1000]
        with self.assertRaises(ValueError):
            compare(report(100), other, 1.25)


if __name__ == "__main__":
    unittest.main()
