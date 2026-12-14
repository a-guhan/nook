**nook** is a slim Markdown reader for the terminal, with a fuzzy file finder: `nook FILE.md` reads a file, `nook [FOLDER]` finds one.
Try it with `nix run github:a-guhan/nook`, or add the flake as the input `nook` and put `inputs.nook.packages.${pkgs.stdenv.hostPlatform.system}.default` in home-manager's `home.packages`.

Don't take it too seriously: I made this purely out of free will, to craft something that works for me instead of using what's already out there.
