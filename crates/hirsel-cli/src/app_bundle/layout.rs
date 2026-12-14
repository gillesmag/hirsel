//! Where each part of one member's installation lies, per target.
//!
//! The installation root is one directory for both of its readers: it holds the Exec policy
//! (EXEC-2 installed profiles) and the member image, whose directory is the root that an
//! `InstalledDir` grant resolves beneath (launch.md "Installed directories"). Every recorded
//! path is relative to it and is the same on every target; only the root's place differs.
//!
//! | Part | Root-relative path |
//! |---|---|
//! | member image | `<key>` |
//! | launcher, which serves the resolver | `hirsel` |
//! | Exec policy and install record | `exec.hcfg` |
//! | bundle manifest | `bundle.json` |
//! | helper image of profile `<p>` | `libexec/<p>` |
//! | asset slot `<s>` | `assets/<s>/...` |
//!
//! The root is `<key>/` on Linux and other targets, and `<key>.app/Contents/MacOS/` for a
//! program on `*-apple-darwin`, whose `Contents/Info.plist` lies outside the root. Hosted
//! Places and jobs always use the plain tree and carry no launcher: the serving host's
//! launcher starts them.

/// The policy file at the installation root. An owner's build binds its Exec grant to it.
pub const POLICY: &str = "exec.hcfg";
/// The bundle manifest. It is outside the inventory it describes.
pub const MANIFEST: &str = "bundle.json";
/// The launcher binary name. `hirsel launcher run IMAGE` supplies the resolver.
pub const LAUNCHER: &str = "hirsel";
/// The directory of bundled helper images.
pub const HELPERS: &str = "libexec";
/// The directory of asset slots, as the checked plan's ship destinations name them.
pub const ASSETS: &str = "assets";

/// Root entries a member key may not take, since its image lies beside them.
pub const RESERVED: [&str; 5] = [POLICY, MANIFEST, LAUNCHER, HELPERS, ASSETS];

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
pub enum Layout {
    Tree,
    MacApp,
}

impl Layout {
    /// A desktop program for an Apple target is an application bundle. Everything else,
    /// and every hosted build, is a plain tree.
    pub fn for_member(target: &str, program: bool) -> Self {
        if program && target.ends_with("-apple-darwin") {
            Self::MacApp
        } else {
            Self::Tree
        }
    }

    /// The directory published under the output directory.
    pub fn top(self, key: &str) -> String {
        match self {
            Self::Tree => key.into(),
            Self::MacApp => format!("{key}.app"),
        }
    }

    /// The installation root, relative to the published directory.
    pub fn inner(self) -> &'static str {
        match self {
            Self::Tree => "",
            Self::MacApp => "Contents/MacOS",
        }
    }

    pub fn helper(profile: &str) -> String {
        format!("{HELPERS}/{profile}")
    }

    /// The install directory of an asset slot.
    pub fn assets(slot: &str) -> String {
        format!("{ASSETS}/{slot}")
    }

    /// The property list of an application bundle, relative to the published directory.
    pub fn info_plist(self, key: &str) -> Option<(&'static str, String)> {
        (self == Self::MacApp).then(|| {
            let key = key
                .replace('&', "&amp;")
                .replace('<', "&lt;")
                .replace('>', "&gt;");
            let text = format!(
                "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
                 <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
                 <plist version=\"1.0\">\n<dict>\n\
                 \t<key>CFBundleExecutable</key>\n\t<string>{key}</string>\n\
                 \t<key>CFBundleName</key>\n\t<string>{key}</string>\n\
                 \t<key>CFBundlePackageType</key>\n\t<string>APPL</string>\n\
                 </dict>\n</plist>\n"
            );
            ("Contents/Info.plist", text)
        })
    }
}
