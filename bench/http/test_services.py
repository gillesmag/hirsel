import unittest

from services import generator_bound


class GeneratorHeadroom(unittest.TestCase):
    def test_only_less_than_a_fifth_spare_is_generator_bound(self):
        # The README promises censoring only below 20% spare CPU; 1 - 0.8 rounds below 0.2.
        for cpu, bound in ((0.79, False), (0.80, False), (0.81, True)):
            with self.subTest(cpu=cpu):
                self.assertIs(generator_bound([{"ClientCPU": 0.1}, {"ClientCPU": cpu}]), bound)


if __name__ == "__main__":
    unittest.main()
