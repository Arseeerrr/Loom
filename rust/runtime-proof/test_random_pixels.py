from collections import Counter
import unittest

from check_random_pixels import decorate


class RandomPixels(unittest.TestCase):
    def test_seed_repeats_the_page_and_keeps_the_generated_actions(self):
        source = 'state rows = []\nVStack(spacing: 0) {\n    HStack { Text("Next") }\n}\n'
        actions = [{"scroll": i} for i in range(24)]
        combinations = Counter()
        for seed in range(1, 301):
            body, scenario = decorate(seed, source, dict(actions=actions))
            self.assertEqual((body, scenario), decorate(seed, source, dict(actions=actions)))
            self.assertIn('HStack { Text("Next") }', body)
            self.assertIn('Image("landscape")', body)
            self.assertEqual([a for a in scenario["actions"] if "scroll" in a], actions)
            self.assertEqual(len(scenario["actions"]), 32)
            combinations[scenario["theme"], scenario["direction"]] += 1
        self.assertEqual(combinations, {(theme, direction): 75 for theme in ("light", "dark")
                                        for direction in ("ltr", "rtl")})
