MIDI bytes in, plain timed events for the fugue engine out.

Three layers, and this is the middle one:

1. **The host** gets bytes and a time from Web MIDI, the operating system or a serial port. Which
   device, which controller goes to which knob, and how a person says so, are the host's too.
2. **`fugue-midi`** makes [`Event`]s of them, by a table that the host fills ([`Map`]). It has no
   dependency, allocates nothing, keeps no clock and knows of no screen.
3. **The engine** plays the events. It never sees a MIDI byte.

```
use fugue_midi::{Event, Map, Midi};

// The keys play process 0, whose knobs are the piece's knobs 4, 5 and 6; processes 1 and 2 are drums.
let mut midi = Midi::new(Map::simple(Some(0), 4..7, [1, 2]));
let mut heard = Vec::new();
midi.feed(480, &[0x90, 60, 127, 0xB0, 21, 64, 0x99, 37, 127], |timed| heard.push(timed.event));
assert_eq!(heard, [
    Event::KeyDown { process: 0, channel: 0, key: 60, strength: 1.0 },
    Event::Knob { knob: 4, position: 64.0 / 127.0 },
    Event::KeyDown { process: 2, channel: 9, key: 37, strength: 1.0 },
]);
```

## What turns and strikes what, if nobody says

[`Map::simple`] has two rules. **Both are provisional**: they are there to be tried, and to be changed or taken out. That function fills
the table, and [`Midi`] and [`Map`] carry the rules out.

**1. The keys play one process, and controllers turn its knobs in the order they are first touched.** The first that is turned has the first knob
its text declares, the next new one the second, until the knobs run out.

- A controller is its channel and its number, on any channel: number 21 on two channels is two of them.
- It is touched with the first value that is neither 0 nor 127. A button sends those two and nothing else, so it never has a knob. The price: a knob that stands at an end gets its place a message
  later than it might, and a switch that sends a controller cannot be used for a knob.
- A place is kept for as long as the [`Midi`] is there. After an edit the controller that was third turns the third knob of the new build, also if the names have changed; and if the keys go over to another process, the third
  of that. A knob that the score drives does not turn, and has its place all the same.
- Never a knob: the pedals (64 to 69), data entry and parameter numbers (6, 38, 96 to 101), and the mode messages (120 to 127). The modulation wheel (1) and bank select (0 and 32) are like any other number: a wheel is there to be turned, and a
  Midi Fighter Twister's first encoder sends 0. A row in [`Map::controls`] comes first.
- A controller of 14 bits sends two numbers, and so takes two knobs. A device that does needs a row with [`Mode::Fine`].
- The knob goes to where the controller is as soon as that is moved. It is not picked up first.

**2. Channel 10 strikes the drums in order.** Key 36 strikes the first process that takes `trig` or `gate` and no `note`, 37 the second, in the order of the text. A key
below 36 or past the last drum does nothing. If the patch has no drum, that channel plays the process of the keys, as the others do.

The keys are those from A0 up, on any channel, or on any but that one if there are drums. A host is free to leave all this alone and to fill the table some other way.

## What becomes of what

| MIDI | Here |
|---|---|
| Note On | [`Event::KeyDown`]; its strength is a gain, `(velocity / 127)²`, or `velocity / 127` with [`Curve::Linear`] |
| Note Off, Note On with velocity 0 | [`Event::KeyUp`], when the pedal is up |
| Pitch Bend | [`Event::Bend`], ±2 semitones, or what [`Map::bend_range`] or Registered Parameter 0 says. One step is 1/8192 of the range, both ways: all the way down is −2, and all the way up is 2 × 8191 / 8192 = 1.99976, 0.02 cents short |
| Controller with a row, or one that was touched | [`Event::Knob`] |
| 64, sustain | Holds back the keys' ups from 64 on, and lets them go below. A key struck again while the pedal holds it is a new strike and one note, so it comes up once |
| 66 and 67, sostenuto and soft | [`Event::Pedal`], and nothing else |
| 98 to 101, 6, 38 | The bend's range, for Registered Parameter 0; the others are taken and dropped. With no parameter chosen, 6 and 38 turn what a row says. Data Increment and Decrement (96, 97) do not change the range |
| 120, All Sound Off | [`Event::KeyUp`] for every key, then [`Event::Silence`] |
| 121, Reset All Controllers | The pedals up and the bend in the middle. Knobs and the bend's range stay |
| 123 to 127, All Notes Off | [`Event::KeyUp`] for each key that is down, when the pedal is up |
| Pressure, Program Change | A [`Message`], and no event: nothing in the engine takes one |
| Clock, System Exclusive, the rest | Nothing |

## A "learn" button

The host asks [`Midi::last_moved`] once to forget what came before, and then until it gives an answer: that is the
channel and number of the controller that was moved. It puts a [`Control`] with them in a copy of
[`Midi::map`], and gives that to [`Midi::set_map`]. To change that one row and nothing else there is [`Midi::set_control`].

## After an edit

Processes and knobs are numbers that hold for one build of the engine. The new engine has the keys that are down, so the host
gives the table with the new numbers to [`Midi::rebuilt`], which lets none of them go, and not to [`Midi::set_map`].

## Controllers with no end

An encoder that only says "a step up" or "a step down" ([`Mode::Offset`], [`Mode::TwosComplement`]) needs to be told
where its knob is: [`Midi::knob_at`]. There is no mode for a third kind, which gives the sign in the seventh bit.
