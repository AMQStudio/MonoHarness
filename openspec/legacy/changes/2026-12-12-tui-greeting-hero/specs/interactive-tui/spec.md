# Spec Delta

## ADDED Requirements

### Requirement: Centered Mono Logo and Time-of-Day Greeting on Empty New Chats
When the active chat timeline is empty and the feed meets the minimum size, the TUI SHALL render a centered hero: the official Mono symbol as 1-cell half-block glyphs in brand Paper/Carbon (by bg luminance), above one Indonesian greeting picked by hour bucket + calendar date from pools of 15+. The hero SHALL vanish once any timeline item exists; below minimum size the welcome block renders instead.

#### Scenario: Fresh chat shows logo and bucket greeting
- **WHEN** a new empty chat is open at 10:30 local time with a wide terminal
- **THEN** the centered block shows the symbol glyphs and a pagi greeting from the pool, identical across redraws that day.

#### Scenario: First message removes the hero
- **WHEN** the user sends the first message in that chat
- **THEN** the hero is gone completely and normal feed rendering applies; reopening the chat later also shows no hero.

#### Scenario: Narrow feed falls back to welcome text
- **WHEN** the feed area is below the documented minimum width or height
- **THEN** no clipped logo is drawn and the existing welcome lines render instead.
