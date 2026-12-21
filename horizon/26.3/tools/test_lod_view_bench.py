"""Regression cases from a 12-chunk-near integrated world transfer."""
import unittest

from lod_view_bench import served_flight, serving_distance


class ServingDistance(unittest.TestCase):
    def test_losing_the_source_in_flight_does_not_improve_frame_times(self):
        flight = dict(observed=3000, source=2999, active=2600, listed=0)
        self.assertFalse(served_flight(flight, 512))
        flight.update(source=3000)
        self.assertTrue(served_flight(flight, 512))
        flight.update(source=0, active=0)
        self.assertFalse(served_flight(flight, 512))
        self.assertTrue(served_flight(flight, 0))

    def test_setting_survives_a_failed_end_lookup(self):
        end = dict(source='none', source_attempted=True, effective_distance=65536,
                   terrain_distance=12, target_tiles=0)
        self.assertFalse(serving_distance(end, 12))
        end.update(source_pending=True)
        self.assertFalse(serving_distance(end, 12))
        end.update(source='integrated', source_pending=False, terrain_distance=65536)
        self.assertFalse(serving_distance(end, 12))
        end.update(target_tiles=6889)
        self.assertTrue(serving_distance(end, 12))
        end.update(effective_distance=0)
        self.assertFalse(serving_distance(end, 12))
        end.update(source='none', terrain_distance=12, target_tiles=0)
        self.assertTrue(serving_distance(end, 12))
