Feature: What an author packs is what a host gets

  Scenario: A signed package goes from the author to the host
    Given an author who prepares, signs and packs a plugin on every runtime
    When a host unpacks it
    Then the signature is valid
    And the plugin works

  # Each row has its own runtime: only it can need the change.
  @native
  Scenario Outline: The pack refuses to break a signature
    Given a signed package that <change>
    When the author packs it
    Then the pack fails and says what to do
    And the package did not change

    Examples:
      | change                                         |
      | does not have its Python dependencies yet      |
      | is packed with precompile                      |
      | is packed into its own folder                  |

  # The archive is the same for each runtime.
  @native
  Scenario Outline: The host refuses a hostile archive
    When a host unpacks an archive that <attack>
    Then the unpack fails
    And nothing was written outside the target folder
    And nothing is left in the target folder

    Examples:
      | attack                                         |
      | has a path that leaves the folder              |
      | has an absolute path                           |
      | has a link                                     |
      | grows to more than the size limit              |

  @python
  Scenario: A stub makes a plugin that loads
    Given a Python stub that the CLI made from the interface
    When the author fills in the methods
    Then the host loads the plugin

  # The Python plugins of a process share their modules.
  @python
  Scenario: Two packages have a module with the same name
    Given two packages whose modules have the same name
    When the host loads both
    Then the host refuses the second one, and the error names the module
    And the first one works
