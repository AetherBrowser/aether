# Copyright 2026 The Aether Project Developers. See the COPYRIGHT
# file at the top-level directory of this distribution.
#
# Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
# http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
# <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your
# option. This file may not be copied, modified, or distributed
# except according to those terms.

import logging
import unittest

from servo.package_commands import PackageCommands


AETHER_CARGO_TOML = """\
[package]
name = "aether"
# Product version (`aether --version`). Not inherited from the workspace:
# `[workspace.package] version` stays the Servo version
version = "0.3.0"
rust-version.workspace = true

[package.metadata.aether]
dev-name = "Gulbursk"
"""

WORKSPACE_CARGO_TOML = """\
[workspace]
members = ["ports/aether"]

[workspace.package]
version = "0.9.0"
authors = ["The Aether Project Developers"]

[workspace.dependencies]
# Begin workspace-version dependencies - Don't change this comment, we grep for it in scripts!
servo = { version = "=0.9.0", path = "components/servo", default-features = false }
servo-net = { version = "=0.9.0", path = "components/net" }
# End workspace-version dependencies - Don't change this comment, we grep for it in scripts!
web_atoms = "0.3.0"
"""


class ReleaseVersion(unittest.TestCase):
    def test_accepts_dotted_product_versions(self):
        self.assertTrue(PackageCommands._is_release_version("0.3.0"))
        self.assertTrue(PackageCommands._is_release_version("0.10.0"))

    def test_rejects_incomplete_or_prefixed_versions(self):
        self.assertFalse(PackageCommands._is_release_version("0.3"))
        self.assertFalse(PackageCommands._is_release_version("v0.3.0"))
        self.assertFalse(PackageCommands._is_release_version("0.3.0-rc1"))

    def test_accepts_a_development_name(self):
        self.assertTrue(PackageCommands._is_dev_name("gulbursk"))
        self.assertTrue(PackageCommands._is_dev_name("Baby Opossum Posse"))

    def test_rejects_an_empty_or_quoted_development_name(self):
        self.assertFalse(PackageCommands._is_dev_name(""))
        self.assertFalse(PackageCommands._is_dev_name('gul"bursk'))


class PackageVersion(unittest.TestCase):
    def test_updates_aether_package_version_only(self):
        updated = PackageCommands._replace_package_version(AETHER_CARGO_TOML, "0.4.0")
        self.assertIn('version = "0.4.0"', updated)
        self.assertNotIn('version = "0.3.0"', updated)
        self.assertIn("rust-version.workspace = true", updated)

    def test_reads_and_replaces_the_development_name(self):
        self.assertEqual(PackageCommands._read_dev_name(AETHER_CARGO_TOML), "gulbursk")
        updated = PackageCommands._replace_dev_name(AETHER_CARGO_TOML, "next-name")
        self.assertEqual(PackageCommands._read_dev_name(updated), "next-name")
        self.assertNotIn("gulbursk", updated)
        self.assertIn('version = "0.3.0"', updated)

    def test_updates_workspace_and_path_versions_without_touching_other_crates(self):
        updated = PackageCommands._replace_workspace_version(WORKSPACE_CARGO_TOML, "0.10.0")
        updated = PackageCommands._replace_path_versions(updated, "0.10.0")
        self.assertIn('[workspace.package]\nversion = "0.10.0"', updated)
        self.assertIn('version = "=0.10.0"', updated)
        self.assertIn('web_atoms = "0.3.0"', updated)
        self.assertNotIn("0.9.0", updated)


def run_tests():
    verbosity = 1 if logging.getLogger().level >= logging.WARN else 2
    suite = unittest.TestSuite()
    suite.addTests(unittest.TestLoader().loadTestsFromTestCase(ReleaseVersion))
    suite.addTests(unittest.TestLoader().loadTestsFromTestCase(PackageVersion))
    return unittest.TextTestRunner(verbosity=verbosity).run(suite).wasSuccessful()
