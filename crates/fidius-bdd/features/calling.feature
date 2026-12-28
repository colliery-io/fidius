Feature: The same call gives the same result on every runtime

  A host does not need to know how a plugin was built. The same interface and
  the same arguments give the same result, or the same kind of error.

  Background:
    Given an interface "Speaker" and a plugin of it on every runtime

  Scenario: Values arrive as they were sent
    When the host sends each value below and the plugin sends it back
      | text with accents and emoji      |
      | an empty text                    |
      | the largest and smallest i64     |
      | the largest u64                  |
      | a fraction                       |
      | an empty list, and a nested list |
      | a map with text keys             |
      | a record inside a record         |
    Then the host gets the same value

  @gap-python:FIDIUS-T-0250
  Scenario: An option and an enum arrive as they were sent
    When the host sends each value below and the plugin sends it back
      | no value, and a present value |
      | each case of an enum          |
    Then the host gets the same value

  Scenario: A method takes no argument, one, or several
    When the host calls a method with 0, 1 and 4 arguments
    Then each argument arrives in its own place

  Scenario: Raw bytes pass unchanged
    When the host sends 2 MB of bytes to a raw method that reverses them
    Then the host gets the bytes in reverse order

  Scenario: The order of the methods in the plugin does not matter
    Given a plugin that lists its methods in another order than the interface
    When the host calls each method by name
    Then each call runs the method with that name

  Scenario: A plugin reports an error
    When the plugin returns an error with a code, a message and details
    Then the host gets a plugin error with that code, message and details

  Scenario: A plugin crashes in a call
    When a method panics, or raises an exception that it does not expect
    Then the host gets an error
    And the host can load and call another plugin
    And the next call to the same plugin works

  @gap-wasm:FIDIUS-T-0251
  Scenario: The error of a crash says what happened
    When a method panics, or raises an exception that it does not expect
    Then the host gets an error that has the message of the plugin

  Scenario: Many threads call one plugin
    When 20 threads call the plugin at the same time
    Then each thread gets the result of its own call
