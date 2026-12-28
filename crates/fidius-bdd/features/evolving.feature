Feature: An interface can grow without breaking the plugins that exist

  A host gets a client for a plugin when it can call the plugin safely. When it
  cannot, the host gets an error that says why. It never runs a different method.

  Scenario: An old plugin works after an optional method is added
    Given a plugin on every runtime from before "whisper" was added
    When a host of the new interface loads it
    Then the methods that the plugin has work
    And "whisper" says that it is not implemented

  Scenario: A new plugin leaves out an optional method
    Given a plugin on every runtime that is built without "whisper"
    When the host loads it
    Then the methods that the plugin has work
    And "whisper" says that it is not implemented

  Scenario: A plugin has only some of the optional methods
    Given an interface with three optional methods, and a plugin with the second
    When the host asks which optional methods the plugin has
    Then only the second one is there

  Scenario: A plugin leaves out a required method
    Given a plugin on every runtime that has no "name"
    When the author builds it, and the host loads it
    Then one of the two fails, and the error names the method

  Scenario Outline: The host refuses a plugin of a different interface, with no setting
    Given a plugin on every runtime that was built before <change>
    When a host of the new interface makes a client for it
    Then the host gets an error before any call
    And the error says that the interface is different

    Examples:
      | change                                      |
      | a required method was added                 |
      | a required method was removed               |
      | an argument of a required method changed    |
      | the result of a required method changed     |
      | the plugin was made for another interface   |

  @native
  Scenario: An optional method is added at the end
    Given a native plugin from before "whisper" was added as the last method
    When a host of the new interface loads it
    Then each method of the plugin runs, and "whisper" is not implemented

  @native
  Scenario: An optional method is added between two other methods
    Given a native plugin from before "whisper" was added after "say"
    When a host of the new interface makes a client for it
    Then the host gets an error before any call
    And the error names the method

  @native
  Scenario: The methods of the interface change places
    Given a native plugin from before "say" and "name" changed places
    When a host of the new interface makes a client for it
    Then the host gets an error before any call
    And the error names the method

  # Python and WASM find methods by name, so a moved method is safe there.
  @python @wasm
  Scenario: Methods move, on Python and WASM
    Given a Python and a WASM plugin from before "say" and "name" changed places
    When a host of the new interface loads each one
    Then each call runs the method with that name

  # Today the plugin gets wrong values with no error: the host sent depth 1,
  # width 2, height 3, and the plugin saw width 1, height 2.
  # The docs say never to change a record.
  @native @gap:decided-2026-12-27
  Scenario: A record changes and keeps its name
    Given a native plugin from before a field was added to the record "Size"
    When a host of the new interface makes a client for it
    Then the host gets an error before any call
