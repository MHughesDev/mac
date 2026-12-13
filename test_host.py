from unittest import TestCase, mock
from orbit import host


class HostTests(TestCase):
    def test_unsupported(self):
        with mock.patch.object(host.platform, "system", return_value="Windows"):
            with self.assertRaisesRegex(host.HostError, "Xcode"):
                host.developer_dir()

    @mock.patch.object(host.platform, "system", return_value="Darwin")
    def test_active_xcode(self, _):
        with mock.patch.object(host, "run", return_value="/Xcode Beta/Developer/usr/bin/simctl"):
            with mock.patch.object(host.Path, "is_dir", return_value=True):
                self.assertEqual(str(host.developer_dir()), "/Xcode Beta/Developer")
            with self.assertRaises(host.HostError):
                host.developer_dir()
