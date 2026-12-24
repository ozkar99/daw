# daw

The goal of this project is to have an AI-native DAW that is fully open-source and as such easily extensible by vibe-coding it.

Main motivation is that usually i know what i want to do but finding the correct button to click on existing DAWs is a bit frustrating.

If we can use natural langauge to be able to control it it would be a much better user XP, it also opens a bunch of opportunities towards AI automation of mixing, midi-control, etc...

The intention is to be able to deliver this with an embedded small open-weight model so it can run fully offline.

I wanna make clear that i've no experience on audio programming other than a bit of midi knowledge.

##  AI Usage on this project

Most of the code will be vibecoded (all?) with a focus on manually architecting the types (and traits) to guarantee easy extraction of crates resulting from this.

As you can see from the awful grammar on this README it was fully writing by a human (me).

## Roadmap (i have no idea what i am doing, ill vibecoded stuff as needed).

- [x] Empty GUI application
- [x] Audio interface Integration (Windows only for now)
- [x] Midi interface integration
- [x] Action Definitinos
- [x] Cli support for discovering and executing actions
- [ ] Support for VST
- [ ] Support for VST3
- [ ] Single track support
- [ ] NAM support
- [ ] Multi-track support
- [ ] WAV support
- [ ] ????
- [ ] Profit

## Philosophy / Design / Braindump

The UI should follow an event-based architecture where every exposable UI element also contains an embedded trait at the top-level for either MCP or CLI control (which an agent can use).

Due to the sheer complexity and number of tools a DAW provides, not to mention that every plugin, virtual instrument, track, etc... will add more tools it will be interesting how to manage tools coming in and out of context (probably some sort of proxy meta tool that multiplexes the rest of the tools?).

Unclear if the embedded model is feasible or desirable due to runtime/execution characteristics, this could be a good opportunity to explore distillation/fine-tuning/post-training.

This project is also a good opportunity to learn about working with audio streams, and potentially diving into extending "on-the-fly VSTs" thru the agent window.