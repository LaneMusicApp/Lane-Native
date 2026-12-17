<p align="center">
  <img src="https://raw.githubusercontent.com/OryvaMusicApp/.github/main/profile/assets/banner.svg" width="100%" alt="Oryva Native">
</p>

# Oryva Native

Experimental native Rust/Slint client for Oryva. This development snapshot is not a production release.

Oryva is an independent project and is not affiliated with Lane (sklane.com). Existing release links and technical identifiers remain valid during the transition.

Build and test instructions: [lane-prototype/README.md](lane-prototype/README.md).
Migration and acceptance gates: [lane-prototype/MIGRATION_PLAN.md](lane-prototype/MIGRATION_PLAN.md).

Android: the obsolete standalone Kotlin/Compose audio demo has been removed. The Rust Android ARM64/ARMv7 platform checks remain in Native Rust CI; they do not produce an installable Oryva APK.

Offline fixtures are synthetic. Do not commit credentials, real account exports, audio downloads or private user data. The existing stable client and backend are unchanged.
