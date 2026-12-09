# Adding a model

Since 0.1.14: `follows` and the `ADDED_MODELS` table are in Spindle and Spindle for
Browser from that release on.

For whoever is asked "add model X of provider Y" (a person, or an agent such as Claude
Code or Codex). It holds for every provider alike: GLM, ChatGPT, OpenAI, Anthropic, Kimi,
DeepSeek, a local server, one of a user's own.

The rule everything here rests on: **a model can follow a model the catalog already has**
(`follows` in its entry). It is then asked for exactly as that model is (which API, how
reasoning is asked for, every rule that reads a model's name) and takes that model's
settings wherever its own entry is silent. Never its price. The request still carries
the new model's own name.

So most new models need no code. Pick the smallest step that fits:

| Step | When | What changes |
|---|---|---|
| 0. Nothing | You only want to use it | Sign in or save the key (the provider's own list adds it), or type its name in the model box. It follows the model before it in its family by itself (`gpt-#-sol`, `claude-opus-#`, `glm-#`, `k#-pro`: the name with its version numbers apart). |
| 1. A catalog row | You want it listed, priced, or following a model its name does not point to | One entry in a `providers.json`. No build. |
| 2. A built-in row | Every install should have it | One row in `ADDED_MODELS`. One file. |
| 3. Its own rules | The release notes say it is asked for in a new way | The provider's rules, and their tests. |

## First: read the release notes

A model's name says little. Before step 1, 2 or 3, find these in the provider's own
release notes or model page, and write down where each came from:

- **Its exact id** as the API takes it, and any alias the provider also answers to.
- **Which API serves it**, and whether tool calling needs a particular one. (OpenAI serves
  its GPT-6 models' tool calls over the Responses API only; Chat Completions refuses them.)
- **How reasoning is asked for**: the parameter and its values (effort names, a budget,
  on/off, adaptive), whether it can be turned off, and what it does when nothing is said.
- **Context window** and **most output tokens**.
- **What it takes**: pictures, tool calls, prompt caching.
- **Price** per million tokens: input, output, cached input, cache write. Any tier (a
  long-context rate, say).
- **Which existing model it is asked for exactly as.** That is what it follows. If none
  is, it is step 3.
- **What it retires**, and when.

If the notes do not say something, do not guess it: leave it out (the entry stays silent
and the followed model's value stands) or leave the model unpriced.

## Step 1: a row in a catalog file

`providers.json` is Dext's catalog format (the extension: Settings, Providers, Provider
list, **Import providers.json**; the host: `~/.dext/providers.json`). In the provider's entry, name the
model in `models` and give it an entry in `model_specs`. With a file already in use, add
those two things to that provider's entry and leave the rest. With none, this is a whole
file (GLM-4.7, which Z.ai serves and Spindle's own list lacks, following GLM-4.6):

```json
{
  "version": 4,
  "providers": [{
    "id": "glm",
    "api_provider": "anthropic",
    "base_url": "https://api.z.ai/api/anthropic",
    "default_model": "glm-5.3",
    "models": ["glm-4.7"],
    "model_specs": {
      "glm-4.7": {"follows": "glm-4.6"}
    }
  }]
}
```

- `id`, `api_provider`, `base_url` and `default_model` are the four things a provider's
  entry must say; copy them as Spindle has them for that provider. Everything else of the
  provider, its other models and every other provider stay as built in: the file's models
  are added after them.
- Keys of `model_specs` are lowercase.
- Beside `follows`, an entry says only what differs from the model it follows:
  `context_window`, `max_output_tokens`, `effort_levels`, `capabilities`
  (`image_input`, `tools`, `reasoning`, `prompt_cache`), and its price, `pricing`
  (`input_usd_per_mtok`, `output_usd_per_mtok`, `cache_read_usd_per_mtok`,
  `cache_create_usd_per_mtok`). Without `pricing` the model is unpriced: its cost is not
  counted, and a thread with a spend limit refuses it. A price a file gives a model
  Spindle does not price itself is charged as stated, at every size of request (the
  steps below are for built-in prices).
- A model with no `effort_levels` is asked for at most `high`. llama.cpp says which efforts
  its model takes: since 0.1.15 the extension asks for those wherever the file states
  none, so a local model needs no entry for them.
- A model listed without an entry is as the file has it: it follows nothing unless its
  entry says so. (Only a name the catalog does not list at all, typed by hand or found in
  a provider's list, follows by its family.)
- A model Spindle's own catalog has an entry for cannot be made to follow another: a
  `follows` for it is ignored.
- Following by family (step 0) looks among the models that have an entry in
  `model_specs`, as every built-in model has. A provider of your own that only lists
  its models gives a new one nothing to follow by itself: say `follows` in its entry.
- On a computer that also runs Dext, `~/.dext/providers.json` is Dext's file too. Dext
  does not know `follows`: it reads past it, and writes the file without it the next
  time it saves its catalog (a provider or model changed there). The model stays
  listed, no longer following. Look at the row again after changing providers in Dext,
  or make it a built-in row (step 2). A file imported into the extension is its own.

## Step 2: a row in the built-in catalog

[`dext-engine/provider/src/catalog.rs`](../dext-engine/provider/src/catalog.rs), the table `ADDED_MODELS`. One row, whichever
provider:

```rust
AddedModel {
    providers: &["PROVIDER"],          // every provider id that offers it
    model: "NEW-MODEL",
    follows: "EXISTING-MODEL",         // the new model is listed right before this one
    price: Some([2.0, 10.0, 0.1, 2.5]), // input, output, cached input, cache write; None: unpriced
    context_window: None,              // only where it differs
    max_output_tokens: None,
},
```

A ChatGPT model usually belongs to three providers: `chatgpt-plan` (Sign in with
ChatGPT), `chatgpt` (the Codex route) and `openai` (an API key).

A row's model is what its row states and no more: nothing is filled in by its name (no
price, no capability), and the rest is the followed model's.

Its price is billed in the followed model's steps: a model that follows one OpenAI
charges more for above 272,000 input tokens is charged more there too, on its own price
([`spindle/store/src/spend.rs`](../spindle/store/src/spend.rs), `price`). If the notes give the new model other steps, or
none, that is step 3.

Then, if it should be what new threads use, set that provider's `default_model`, and
run the checks below. A test already holds every row to a model its providers list.

## Step 3: a model asked for in a new way

Only when the notes say so. These are the rules that read a model's name. A model that
follows another is given that model's name in every one of them. A model with a rule of
its own stops following: its entry states its settings itself (no `follows`), and its
name goes into each rule that applies to it.

| Provider | In `dext-engine/provider/src/catalog.rs` | In `spindle/store/src/` |
|---|---|---|
| OpenAI, ChatGPT | `is_openai_responses_model` (which API), `is_gpt_6_responses_tools_only_model`, `is_gpt_6_sol_or_luna_model`, `is_gpt_6_2_model` (where the system text goes), `chatgpt_reasoning_effort`, `normalize_chatgpt_model_slug`, `openai_responses_model_specs`, `chatgpt_plan_models` | `shape.rs`: `reasoning`, `request_body_for`, `chat_output_cap`; `spend.rs`: `long_context` |
| Anthropic | `is_claude_*_model`, `claude_5_5_spec` | `shape.rs`: `claude_thinking` (by generation: it reads the numbers in the name), `adaptive`, `reasoning`; `spend.rs`: `price` (Haiku 5.5), `estimate_overrides_wire_cost` (this one by the `claude-` in the model's own name) |
| Kimi | `is_kimi_adaptive_model`, `kimi_spec` | `shape.rs`: `reasoning` (`official_kimi`) |
| GLM | `is_glm_5_3_model`, `is_glm_5_4_model`, `GLM_CONTEXT_HINTS`, `glm_spec` | `shape.rs`: `official_glm` |
| DeepSeek | `canonical_deepseek_model`, `deepseek_model_pricing` | `shape.rs`: `reasoning` (`deepseek`) |
| Local servers | `is_local_llama_provider` | `shape.rs`: `reasoning` (`local`, `ollama`) |
| Every provider | `builtin_model_pricing`, `hydrate_builtin_model_specs` (what is filled in by name), `built_in_provider_profiles` (the lists) | |

The extension reads providers' own lists in [`spindle/chrome/models.mjs`](../spindle/chrome/models.mjs) (`readListing`):
a new kind of list, or a family OpenAI lists that a thread cannot use, is there.

Write the rule's test beside it (the engine's:
[`dext-engine/provider/tests/portable.rs`](../dext-engine/provider/tests/portable.rs) and the
catalog's own tests; request shaping: the tests in
[`spindle/store/src/agent.rs`](../spindle/store/src/agent.rs) and
[`spindle/store/src/embedded/found.rs`](../spindle/store/src/embedded/found.rs)), from the
release notes' own examples. Spindle's tests hold a model that follows another to a
request equal to that model's but for its name, on every provider.

## Checks

From `dext-engine/`:

```
cargo test -p dext-provider
```

From `spindle/` (a scratch `HOME`: one test reads `~/.dext/providers.json` otherwise):

```
cargo test -p spindle-store --lib --features embedded,codex-signin embedded::found
cargo test --workspace --all-features
node chrome/tests/models_found.mjs
```

Then one real, small turn with the model through the build you changed, with a key that
has it. A model that answers proves the row; a refusal names what the notes missed.
Until then say it is unverified.

## What not to do

- Do not write a model that does not exist into the catalog, a doc or a test as if it
  did. Tests that need a future-looking name say it is made up.
- Do not copy a price from the model it follows.
- Do not guess a limit or an effort name: an entry that is silent is correct, a wrong one
  is refused by the provider on the first request.

How the catalog reads `follows`: [engine.md](engine.md#provider-catalog). How a provider's
own list adds models: [embedded.md](embedded.md#models-found-live) and
[chrome.md](chrome.md#models-found-live).
