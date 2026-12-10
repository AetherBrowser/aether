/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */
use std::fs;
use std::path::PathBuf;

use servo::resources::{Resource, ResourceBytes, ResourceReaderMethods};

struct ResourceReaderImpl;

servo::submit_resource_reader!(&ResourceReaderImpl);

impl ResourceReaderMethods for ResourceReaderImpl {
    fn read(&self, res: Resource) -> ResourceBytes {
        let file_path = crate::resources::resource_root_dir_path()
            .join("named_resources")
            .join(res.filename());
        let bytes = fs::read(&file_path).unwrap_or_else(|e| {
            panic!("Failed to read resource file: {:?}: {:?}", file_path, e);
        });
        ResourceBytes::from_vec(bytes)
    }

    fn sandbox_access_files(&self) -> Vec<PathBuf> {
        vec![]
    }

    fn sandbox_access_files_dirs(&self) -> Vec<PathBuf> {
        vec![]
    }
}
