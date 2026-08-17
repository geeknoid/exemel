import binascii
import unittest

from vectors import xml_base64


class OracleBase64Tests(unittest.TestCase):
    def test_only_xml_whitespace_is_ignored(self):
        self.assertEqual(xml_base64(" YQ==\t\r\n"), b"a")

    def test_non_xml_whitespace_is_rejected(self):
        with self.assertRaises(ValueError):
            xml_base64("\u00a0YQ==")

    def test_invalid_alphabet_is_rejected(self):
        with self.assertRaises(binascii.Error):
            xml_base64("!YQ==")

    def test_trailing_content_is_rejected(self):
        with self.assertRaises(binascii.Error):
            xml_base64("YQ==!")

    def test_missing_padding_is_rejected(self):
        with self.assertRaises(binascii.Error):
            xml_base64("YQ")


if __name__ == "__main__":
    unittest.main()
