# A native or a Python plugin has no sandbox.
@wasm
Feature: A WASM plugin can do only what it was given

  With no grant, a WASM plugin has no files, no environment and no network.

  Scenario: A plugin with no grants
    When the plugin reads a file, an environment variable, or opens a connection
    Then each attempt fails inside the plugin
    And the plugin can still answer the call

  Scenario: One environment variable
    Given a grant for the variable "LOG_LEVEL"
    Then the plugin reads "LOG_LEVEL"
    And it cannot see any other variable

  Scenario: One folder, to read
    Given a grant to read the folder "certs"
    Then the plugin reads a file in "certs"
    And it cannot write there
    And it cannot leave the folder, also through "..", or through a link

  Scenario: The network needs two keys
    When only the package asks for HTTP, or only the host allows it
    Then the plugin has no HTTP
    When both do
    Then the policy of the host decides each request

  Scenario: Addresses inside the network of the host
    Given a grant for the network with no policy
    When the plugin connects to localhost, a private address, or cloud metadata
    Then the connection is refused

  Scenario: The host gives less than the author asked for
    Given a package that asks for a folder and for HTTP
    When the host loads it and grants nothing
    Then the plugin has neither

  Scenario: A grant that is too wide or not known
    Given a package that asks for "env", for "fs", or for a misspelled grant
    When the host loads it
    Then the load fails and names the grant

  Scenario: A plugin that never stops
    Given a plugin with an endless loop
    When the host calls it with a time limit of 1 second
    Then the call ends with a timeout
    And the host can use other plugins
