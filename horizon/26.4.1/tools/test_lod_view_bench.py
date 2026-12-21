"""Regression cases from a 12-chunk-near integrated world transfer."""
import unittest

from lod_view_bench import served_flight, serving_distance, timed_flight


class ServingDistance(unittest.TestCase):
    def test_flight_reports_a_gap_between_motion_and_frame_clocks(self):
        self.assertFalse(timed_flight(dict(frames=0, frame_ms=[]), 40))
        result = dict(frames=4, seconds=36.608, frame_ms=[9000, 9608, 9000, 9000])
        self.assertFalse(timed_flight(result, 40))
        result.update(frames=5, seconds=40, frame_ms=result['frame_ms'] + [3392])
        self.assertTrue(timed_flight(result, 40))
        result['camera_clock'] = dict(seconds=40.012, last_ms=16, worst_ms=3392)
        self.assertTrue(timed_flight(result, 40))
        result['camera_clock']['seconds'] = 39
        self.assertFalse(timed_flight(result, 40))
        result['camera_clock']['seconds'] = 40.1
        self.assertFalse(timed_flight(result, 40))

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
