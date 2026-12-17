import importlib.util
import pathlib
import unittest

_spec = importlib.util.spec_from_file_location("owbm_gui", pathlib.Path(__file__).with_name("gui.py"))
gui = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(gui)


class TestConfig(unittest.TestCase):
    def test_parse_config(self):
        text = '# CONFIG_FOO is not set\nCONFIG_BAR=y\nCONFIG_BAZ="hello"\n# note\n'
        e = gui.parse_config(text)
        self.assertEqual(len(e), 3)
        self.assertEqual(e[0]["key"], "CONFIG_FOO")
        self.assertEqual(e[0]["value"], "n")
        self.assertEqual(e[1]["key"], "CONFIG_BAR")
        self.assertEqual(e[1]["value"], "y")
        self.assertEqual(e[2]["value"], '"hello"')

    def test_set_config_value(self):
        text = "# CONFIG_FOO is not set\nCONFIG_BAR=y\n"
        a = gui.set_config_value(text, "CONFIG_FOO", "y")
        self.assertIn("CONFIG_FOO=y", a)
        self.assertNotIn("# CONFIG_FOO is not set", a)
        b = gui.set_config_value(a, "CONFIG_BAR", "n")
        self.assertIn("# CONFIG_BAR is not set", b)
        c = gui.set_config_value(b, "CONFIG_NEW", "m")
        self.assertTrue(c.endswith("CONFIG_NEW=m\n"))


if __name__ == "__main__":
    unittest.main()
