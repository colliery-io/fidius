Feature: With signatures required, only a trusted plugin runs

  The check comes before any code of the plugin runs. A plugin that does not
  pass does not stop the host from using one that does.

  Background:
    Given a host that requires signatures and trusts one key

  Scenario Outline: The host refuses a plugin
    Given a plugin on every runtime that <fault>
    When the host loads it
    Then the host refuses it and says why
    And no code of the plugin ran

    Examples:
      | fault                                           |
      | has no signature                                |
      | is signed with another key                      |
      | was changed after it was signed                 |

  # A native plugin is one file, and its signature covers that file.
  @python @wasm
  Scenario: A package got one more file after it was signed
    Given a signed package with one more file
    When the host loads it
    Then the host refuses it and says why
    And no code of the plugin ran

  Scenario: A trusted plugin loads beside one that is not trusted
    Given a folder with a signed plugin and an unsigned plugin
    When the host loads the signed plugin
    Then it works
    And no code of the unsigned one ran

  Scenario: The error helps to find the problem
    Given a folder where no plugin is signed
    When the host loads a plugin by name
    Then the error names each plugin that it skipped, and the reason

  Scenario: Signatures are not required by default
    Given a host with no signature setting
    Then an unsigned plugin loads
