# Required Cargo features:
#   lidi-send:    command-line, from-tcp, send-mmsg
#   lidi-receive: command-line, to-tcp, receive-mmsg
#   lidi-clients: tcp, inotify
#
# The inotify feature enables --watch in lidi-dir-send. All scenarios use it.
#
Feature: Check lidi-file-send and lidi-file-receive put files in quarantine on error

# ------------------------- FILE ------------------------------

  Scenario: Quarantine file when error occurs in lidi-dir-send
    Given quarantine is enabled without rename
    And an empty directory DIR exists in the input directory
    And lidi is started with max throughput of 1mbit
    And lidi-dir-send is started with recursive static watch
    When we copy a file DIR/A of size 5MB
    And lidi-send is stopped
    Then file DIR/A is moved to the sender's quarantine in 5 seconds

  Scenario: Quarantine file when error occurs in lidi-file-receive
    Given quarantine is enabled without rename
    And lidi is started with max throughput of 1mbit
    And an empty directory DIR exists in the input directory
    And lidi-dir-send is started with recursive static watch
    When we copy a file DIR/A of size 5MB
    And we wait 1 seconds
    And lidi-receive is stopped
    Then file DIR/A is moved to the receiver's quarantine in 5 seconds

# -------------------- DIRECTORY --------------------------

  Scenario: Quarantine directory when error occurs in lidi-dir-send
    Given quarantine is enabled without rename
    And lidi-file-receive uses a temporary directory
    And lidi is started with max throughput of 1mbit
    And lidi-dir-send is started with recursive static watch
    When we move a directory A of size 5MB in the input directory
    And lidi-send is stopped
    Then directory A is moved to the sender's quarantine in 5 seconds

  Scenario: Quarantine directory when error occurs in lidi-file-receive
    Given quarantine is enabled without rename
    And lidi-file-receive uses a temporary directory
    And lidi is started with max throughput of 1mbit
    And lidi-dir-send is started with recursive static watch
    When we move a directory A of size 5MB in the input directory
    And we wait 1 seconds
    And lidi-send is stopped
    Then directory A is moved to the receiver's quarantine in 5 seconds

# ---------------------- FILE RENAME -------------------------

  Scenario: Rename files moved to quarantine by lidi-file-send
    Given quarantine is enabled with rename
    And lidi is started with max throughput of 1mbit
    And lidi-dir-send is started with non-recursive static watch
    When we copy a file A of size 5MB
    And lidi-send is stopped
    Then file A is moved to the sender's quarantine in 5 seconds

  Scenario: Rename files moved to quarantine by lidi-file-receive
    Given quarantine is enabled with rename
    And lidi is started with max throughput of 1mbit
    And lidi-dir-send is started with non-recursive static watch
    When we copy a file A of size 5MB
    And we wait 1 seconds
    And lidi-receive is stopped
    Then file A is moved to the receiver's quarantine in 5 seconds

# ---------------------- DIRECTORY RENAME -------------------------

  Scenario: Rename directories moved to quarantine by lidi-file-send
    Given quarantine is enabled with rename
    And lidi-file-receive uses a temporary directory
    And lidi is started with max throughput of 1mbit
    And lidi-dir-send is started with recursive static watch
    When we move a directory A of size 5MB in the input directory
    And lidi-send is stopped
    Then directory A is moved to the sender's quarantine in 5 seconds

  Scenario: Rename directories moved to quarantine by lidi-file-receive
    Given quarantine is enabled with rename
    And lidi-file-receive uses a temporary directory
    And lidi is started with max throughput of 1mbit
    And lidi-dir-send is started with recursive static watch
    When we move a directory A of size 5MB in the input directory
    And we wait 1 seconds
    And lidi-send is stopped
    Then directory A is moved to the receiver's quarantine in 5 seconds
