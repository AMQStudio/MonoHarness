## ADDED Requirements

### Requirement: What can be configured or declared has an effect
The runtime SHALL refuse a setting or manifest field that no production code reads, and name it in the error. A plugin's
declared activation events SHALL start the plugin when they happen.

#### Scenario: Setting without effect
- **WHEN** a configuration contains the role key `settings`
- **THEN** loading fails with a message that names this key

#### Scenario: Plugin that starts on demand
- **WHEN** a plugin declares `on_capability` for one of its tools and that tool is called while the plugin is stopped
- **THEN** the plugin starts and the call is executed

### Requirement: Sealed log files are verified before use
The store SHALL verify the recorded checksum of a sealed log file before the first read in a process. A mismatch
MUST be reported and the file MUST NOT be read silently.

#### Scenario: Damaged file
- **WHEN** a sealed file was changed on disk
- **THEN** the read reports the damaged file by name
