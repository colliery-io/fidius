Feature: Streams, async calls and configured plugins work the same on every runtime

  Scenario: The plugin makes a stream
    When the host reads 5 items from the plugin
    Then the items come in order, and the stream ends

  Scenario: The host makes a stream
    When the host gives 1,000 items to a plugin that adds them
    Then the plugin saw each item once

  Scenario: A stream in both directions
    When the host gives a stream to a plugin that doubles each item
    Then the host reads the doubled items as it sends them

  Scenario: A slow reader does not fill the memory
    When the host reads slowly from an endless stream
    Then the plugin waits, and does not run ahead

  Scenario: The host stops reading
    When the host drops a stream after 3 items
    Then the plugin releases what the stream used

  Scenario: A stream fails in the middle
    When the plugin fails after 2 items
    Then the host gets 2 items, then one error, then the end

  Scenario: Two configurations of one plugin
    Given a plugin that is loaded two times with different greetings
    Then each one answers with its own greeting

  Scenario: A configuration that the plugin cannot read
    When the host loads a plugin with a wrong configuration
    Then the load fails and says that the configuration is wrong

  # A Python plugin has no async methods: its calls run on threads.
  @native @wasm
  Scenario: Many async calls at the same time
    When the host starts 20 calls that each wait 200 ms
    Then all of them end in much less than 4 seconds

  @native @wasm
  Scenario: The host gives up on a call
    Given a native or WASM plugin with an async method
    When the host drops the call before it ends
    Then the plugin stops the work
    And the next call works

  @native @wasm
  Scenario: A plugin calls the host back
    Given a native or WASM plugin that uses a function of the host
    When the host binds the function
    Then the plugin gets its result
    When the host does not bind it
    Then the plugin gets a clear error, and the host keeps running
