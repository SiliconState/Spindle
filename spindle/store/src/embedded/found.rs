//! What an app found live, added to its catalog (`Catalog::set_found`): models a
//! provider's own model list names that the catalog does not, and model servers on the
//! user's computer (Ollama, LM Studio, llama.cpp, any OpenAI-compatible one).
//!
//! A new model of a provider follows its nearest known sibling (`ModelSpec::follows`:
//! the model of the same family before it; a Sol after `gpt-6.2-sol` would follow it):
//! it is asked for as that model is, whatever the provider (which API, how reasoning is
//! asked for), and takes its efforts, limits and capabilities, never its price, with
//! what the list itself says on top. A server's models make a provider of their own that
//! takes no key and costs nothing. Curated entries always win: a model the catalog knows
//! keeps its settings.
//!
//! The found document (JSON; `gpt-6.3-sol` is a made-up name, for a model released
//! after the catalog was written):
//! ```json
//! {"models": {"openai": [{"id": "gpt-6.3-sol", "context_window": 500000}]},
//!  "local": [{"id": "ollama", "name": "Ollama", "base_url": "http://127.0.0.1:11434/v1",
//!             "models": [{"id": "qwen3:8b", "context_window": 32768, "tools": true}]}]}
//! ```
//!
//! A model entry may also say `max_output_tokens`, `image_input`, `tools`, `reasoning`
//! and `effort_levels` (the efforts it takes by name, lowest first: also those of a model
//! the catalog knows but says none of). A provider's list is its whole list, newest
//! first: a default model it does not name gives way to the first it does. A local entry
//! whose `id` the catalog has (its own `local`, or a server of an imported
//! providers.json: a provider on this computer taking no key) gives that provider the
//! server's models.
use super::env::Result;
use crate::shape::sibling;
use dext_provider_catalog::catalog::{
    self as provider, ModelPricing, ModelSpec, ProviderCatalog, ProviderProfile, RequestContract,
};
use serde_json::{Map, Value};

/// The most models one provider's list may add, and the most servers.
const MAX_MODELS: usize = 200;
const MAX_LOCAL: usize = 16;
/// The most efforts a model may be said to take.
const MAX_EFFORTS: usize = 8;

/// `catalog` with what was `found` (see the module).
pub(crate) fn with_found(catalog: &ProviderCatalog, found: &Value) -> Result<ProviderCatalog> {
    let found = found
        .as_object()
        .ok_or("the found models are a JSON object")?;
    if let Some(key) = found
        .keys()
        .find(|key| !["models", "local"].contains(&key.as_str()))
    {
        return Err(format!("`{key}` is not a key of the found models"));
    }
    let mut catalog = catalog.clone();
    if let Some(models) = found.get("models").filter(|value| !value.is_null()) {
        let models = models
            .as_object()
            .ok_or("`models` maps provider ids to model lists")?;
        for (id, listed) in models {
            let listed = entries(listed, &format!("models.{id}"))?;
            let wanted = provider::canonical_provider_id(id);
            if let Some(profile) = catalog
                .providers
                .iter_mut()
                .find(|profile| provider::canonical_provider_id(&profile.id) == wanted)
            {
                add_models(profile, &listed);
            }
        }
    }
    if let Some(local) = found.get("local").filter(|value| !value.is_null()) {
        let local = local.as_array().ok_or("`local` is a list of servers")?;
        if local.len() > MAX_LOCAL {
            return Err(format!("at most {MAX_LOCAL} local servers"));
        }
        for server in local {
            add_server(&mut catalog.providers, server)?;
        }
    }
    Ok(catalog)
}

/// Where `base_url`'s provider lists its models (for a GET with the provider's own
/// authentication): `/v1/models` beside its requests, and the Codex backend's `/models`.
pub(crate) fn models_url(base_url: &str, contract: RequestContract) -> String {
    let base = base_url.trim_end_matches('/');
    let v1 = if base.ends_with("/v1") {
        format!("{base}/models")
    } else {
        format!("{base}/v1/models")
    };
    match contract {
        // The backend lists the models a client this new may offer.
        RequestContract::ChatGptResponses => {
            format!("{base}/models?client_version={CODEX_LIST_VERSION}")
        }
        // Anthropic's list comes in pages of 20 unless asked for more.
        RequestContract::AnthropicMessages => format!("{v1}?limit=1000"),
        _ => v1,
    }
}

/// The client version the Codex backend's model list is asked for.
const CODEX_LIST_VERSION: &str = "1.0.0";

/// One model a list names, as checked.
#[derive(Debug, Default)]
struct Listed {
    id: String,
    context_window: Option<u64>,
    max_output_tokens: Option<u32>,
    image_input: Option<bool>,
    tools: Option<bool>,
    reasoning: Option<bool>,
    effort_levels: Vec<String>,
}

/// A model id as a list may give one: visible ASCII without spaces or quotes, short.
fn valid_model(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._:-/+@".contains(&byte))
}

/// An effort's name as a list may give one: a short lowercase word.
fn effort_name(value: &Value) -> Option<String> {
    value
        .as_str()
        .filter(|name| (1..=16).contains(&name.len()))
        .filter(|name| name.bytes().all(|byte| byte.is_ascii_lowercase()))
        .map(str::to_string)
}

fn entries(value: &Value, at: &str) -> Result<Vec<Listed>> {
    let items = value
        .as_array()
        .ok_or_else(|| format!("`{at}` is a list of models"))?;
    if items.len() > MAX_MODELS {
        return Err(format!("`{at}` names more than {MAX_MODELS} models"));
    }
    items.iter().map(|item| entry(item, at)).collect()
}

fn entry(item: &Value, at: &str) -> Result<Listed> {
    let object: &Map<String, Value> = item
        .as_object()
        .ok_or_else(|| format!("each model of `{at}` is an object"))?;
    const KEYS: [&str; 7] = [
        "id",
        "context_window",
        "max_output_tokens",
        "image_input",
        "tools",
        "reasoning",
        "effort_levels",
    ];
    if let Some(key) = object.keys().find(|key| !KEYS.contains(&key.as_str())) {
        return Err(format!("`{key}` is not a key of a model of `{at}`"));
    }
    let id = object
        .get("id")
        .and_then(Value::as_str)
        .filter(|id| valid_model(id))
        .ok_or_else(|| format!("a model of `{at}` has no valid `id`"))?;
    let count = |key: &str| -> Result<Option<u64>> {
        match object.get(key) {
            None | Some(Value::Null) => Ok(None),
            Some(value) => value
                .as_u64()
                .filter(|count| (1..=100_000_000).contains(count))
                .map(Some)
                .ok_or_else(|| format!("`{key}` of {id} is a positive whole number")),
        }
    };
    let flag = |key: &str| -> Result<Option<bool>> {
        match object.get(key) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::Bool(flag)) => Ok(Some(*flag)),
            Some(_) => Err(format!("`{key}` of {id} is true or false")),
        }
    };
    let effort_levels = match object.get("effort_levels") {
        None | Some(Value::Null) => Vec::new(),
        Some(levels) => levels
            .as_array()
            .filter(|levels| levels.len() <= MAX_EFFORTS)
            .and_then(|levels| levels.iter().map(effort_name).collect::<Option<Vec<_>>>())
            .ok_or_else(|| {
                format!("`effort_levels` of {id} is a list of at most {MAX_EFFORTS} effort names")
            })?,
    };
    Ok(Listed {
        id: id.to_string(),
        context_window: count("context_window")?,
        max_output_tokens: count("max_output_tokens")?
            .map(|tokens| u32::try_from(tokens).unwrap_or(u32::MAX)),
        image_input: flag("image_input")?,
        tools: flag("tools")?,
        reasoning: flag("reasoning")?,
        effort_levels,
    })
}

/// What a list says of a model, on top of `spec`.
fn listed_spec(mut spec: ModelSpec, listed: &Listed) -> ModelSpec {
    if listed.context_window.is_some() {
        spec.context_window = listed.context_window;
    }
    if listed.max_output_tokens.is_some() {
        spec.max_output_tokens = listed.max_output_tokens;
    }
    let capabilities = &mut spec.capabilities;
    capabilities.image_input = listed.image_input.or(capabilities.image_input);
    capabilities.tools = listed.tools.or(capabilities.tools);
    capabilities.reasoning = listed.reasoning.or(capabilities.reasoning);
    if !listed.effort_levels.is_empty() {
        spec.effort_levels = listed.effort_levels.clone();
    }
    spec
}

/// Adds the models of `listed` that `profile` does not list, each where the list puts
/// it among those it does (a list comes newest first: a model newer than every known
/// one goes first, one between two known ones between them). A default the provider
/// does not offer this account (a plan without it, a model retired) gives way to the
/// first it lists.
fn add_models(profile: &mut ProviderProfile, listed: &[Listed]) {
    let mut at = 0;
    let mut first = None;
    let mut default_listed = false;
    // (Added after the loop: a model follows one the catalog knows, not one found.)
    let mut added = Vec::new();
    for model in listed {
        // As the catalog names it (an alias is the model it stands for).
        let name = provider::normalize_provider_model_value(profile, &model.id);
        let known = profile
            .models
            .iter()
            .position(|known| known.eq_ignore_ascii_case(&name));
        // A name the catalog would send as another could not be asked for by its own.
        if known.is_none() && !name.eq_ignore_ascii_case(&model.id) {
            continue;
        }
        default_listed |= name.eq_ignore_ascii_case(&profile.default_model);
        first.get_or_insert_with(|| name.clone());
        let key = name.to_ascii_lowercase();
        if let Some(position) = known {
            at = position + 1;
            // The efforts it takes, where the catalog says none of it.
            if !model.effort_levels.is_empty()
                && provider::resolve_model_spec(profile, &name)
                    .effort_levels
                    .is_empty()
            {
                let mut spec = profile.model_specs.get(&key).cloned().unwrap_or_default();
                spec.effort_levels = model.effort_levels.clone();
                added.push((key, spec));
            }
            continue;
        }
        // Settings the catalog has for it stay; else it follows its nearest sibling
        // (asked for as that one is, with its settings; its price is not this model's:
        // an unknown one is unpriced), with what the list says of it.
        if !profile.model_specs.contains_key(&key) {
            let spec = ModelSpec {
                follows: sibling(profile, &name).cloned(),
                ..Default::default()
            };
            added.push((key, listed_spec(spec, model)));
        }
        profile.models.insert(at, name);
        at += 1;
    }
    profile.model_specs.extend(added);
    if let Some(first) = first
        && !default_listed
    {
        profile.default_model = first;
    }
}

/// A provider id a found server may take.
fn valid_server_id(id: &str) -> bool {
    (1..=32).contains(&id.len())
        && id
            .bytes()
            .next()
            .is_some_and(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
        && id
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
}

/// Whether `profile` is a model server on the user's computer: it takes no key, at
/// localhost or a loopback address.
fn on_this_computer(profile: &ProviderProfile) -> bool {
    !profile.requires_api_key
        && url::Url::parse(&profile.base_url).is_ok_and(|url| match url.host() {
            Some(url::Host::Domain(name)) => name.eq_ignore_ascii_case("localhost"),
            Some(url::Host::Ipv4(address)) => address.is_loopback(),
            Some(url::Host::Ipv6(address)) => address.is_loopback(),
            None => false,
        })
}

/// Adds the server `value` describes: its models to the provider of its id the catalog
/// has (a model server on this computer), or a provider of its own.
fn add_server(providers: &mut Vec<ProviderProfile>, value: &Value) -> Result<()> {
    let object = value.as_object().ok_or("each local server is an object")?;
    if let Some(key) = object
        .keys()
        .find(|key| !["id", "name", "base_url", "models"].contains(&key.as_str()))
    {
        return Err(format!("`{key}` is not a key of a local server"));
    }
    let id = object
        .get("id")
        .and_then(Value::as_str)
        .ok_or("a local server needs an `id`")?;
    let models = entries(
        object.get("models").unwrap_or(&Value::Null),
        &format!("local.{id}.models"),
    )?;
    if models.is_empty() {
        return Ok(());
    }
    let wanted = provider::canonical_provider_id(id);
    if let Some(profile) = providers
        .iter_mut()
        .find(|profile| provider::canonical_provider_id(&profile.id) == wanted)
    {
        if !on_this_computer(profile) {
            return Err(format!(
                "`{id}` is a provider of the catalog, not a server on this computer taking no key"
            ));
        }
        // The server's models, what it says of each on top of the catalog's own.
        for model in &models {
            let key =
                provider::normalize_provider_model_value(profile, &model.id).to_ascii_lowercase();
            let spec = profile.model_specs.get(&key).cloned().unwrap_or_default();
            profile.model_specs.insert(key, listed_spec(spec, model));
        }
        let names: Vec<String> = models.iter().map(|model| model.id.clone()).collect();
        if !names.iter().any(|name| {
            provider::normalize_provider_model_value(profile, name)
                .eq_ignore_ascii_case(&profile.default_model)
        }) {
            profile.default_model = names[0].clone();
        }
        profile.models = names;
        return Ok(());
    }
    if !valid_server_id(id) {
        return Err(format!(
            "`{id}`: a new local server's `id` is 1-32 lowercase letters, digits or dashes"
        ));
    }
    let name = object
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|name| !name.is_empty() && name.chars().count() <= 64)
        .ok_or_else(|| format!("local server `{id}` needs a `name`"))?;
    let base_url = object
        .get("base_url")
        .and_then(Value::as_str)
        .ok_or_else(|| format!("local server `{id}` needs a `base_url`"))?;
    let parsed = url::Url::parse(base_url).map_err(|error| {
        format!("local server `{id}`: `{base_url}` is not an address ({error})")
    })?;
    if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
        return Err(format!(
            "local server `{id}`: `{base_url}` is not an http(s) address"
        ));
    }
    let mut profile = template();
    profile.id = id.to_string();
    profile.display_name = name.to_string();
    profile.base_url = base_url.trim_end_matches('/').to_string();
    profile.notes = Some(format!(
        "{name}, found running on this computer: its models, taking no key."
    ));
    for model in &models {
        profile.model_specs.insert(
            model.id.to_ascii_lowercase(),
            listed_spec(ModelSpec::default(), model),
        );
    }
    profile.models = models.iter().map(|model| model.id.clone()).collect();
    profile.default_model = profile.models[0].clone();
    let profile = provider::normalize_provider_profile(profile)
        .ok_or_else(|| format!("local server `{id}` makes no provider"))?;
    providers.push(profile);
    Ok(())
}

/// A server's provider: the built-in llama.cpp one's settings (an OpenAI-compatible
/// chat route on this computer, its efforts), no key, no price, no models yet. Made once.
fn template() -> ProviderProfile {
    static TEMPLATE: std::sync::OnceLock<ProviderProfile> = std::sync::OnceLock::new();
    TEMPLATE.get_or_init(made_template).clone()
}

fn made_template() -> ProviderProfile {
    let mut profile = provider::built_in_provider_profiles()
        .into_iter()
        .find(|profile| profile.id == "local")
        .expect("the built-in catalog has its local provider");
    profile.builtin = None;
    profile.model_aliases.clear();
    profile.model_specs.clear();
    profile.model_context_windows.clear();
    profile.model_effort_levels.clear();
    profile.context_window = None;
    profile.env_vars.clear();
    profile.login_url = None;
    profile.oauth_flow = None;
    profile.requires_api_key = false;
    profile.model_defaults.context_window = None;
    profile.model_defaults.max_output_tokens = None;
    profile.model_defaults.pricing = Some(ModelPricing {
        input_usd_per_mtok: 0.0,
        output_usd_per_mtok: 0.0,
        cache_read_usd_per_mtok: 0.0,
        cache_create_usd_per_mtok: 0.0,
    });
    profile
}

#[cfg(test)]
mod tests {
    //! The models these tests find (`gpt-6.3-sol`, `gpt-7-sol`, `claude-opus-6`, `glm-6`,
    //! `kimi-k4-pro`, ...) are made up: no provider offers them. Each stands for a model
    //! released after the catalog was written, which is what a list adds.
    use super::*;
    use crate::driver::Effort;
    use crate::embedded::Catalog;
    use crate::shape::family;
    use serde_json::json;

    fn profile(catalog: &Catalog, id: &str) -> ProviderProfile {
        provider::find_provider_profile(&catalog.provider_catalog(), id).unwrap()
    }

    #[test]
    fn a_family_is_the_name_without_its_version_numbers() {
        for (a, b) in [
            ("gpt-6.2-sol", "gpt-6.3-sol"),
            ("claude-opus-5-5", "claude-opus-6"),
            ("glm-5.3-flash", "glm-6-flash"),
            ("k3.1-pro", "k4-pro"),
            ("deepseek-v4-pro", "deepseek-v5-pro"),
        ] {
            assert_eq!(family(a), family(b), "{a} {b}");
        }
        assert_ne!(family("gpt-6.2-sol"), family("gpt-6.2-astra"));
        assert_ne!(family("glm-5.3"), family("glm-5.3-flash"));
        // The nearest of a family: the one before it, or the oldest when all are newer.
        let glm = profile(&Catalog::builtin(), "glm");
        let nearest = |model: &str| sibling(&glm, model).map(String::as_str);
        assert_eq!(nearest("glm-4.7"), Some("glm-4.6"));
        assert_eq!(nearest("glm-4.5"), Some("glm-4.6"));
        assert_eq!(nearest("glm-6"), Some("glm-5.4"));
        assert_eq!(nearest("glm-5.5-flash"), Some("glm-5.3-flash"));
        assert_eq!(nearest("other-1"), None);
    }

    #[test]
    fn a_new_model_borrows_its_nearest_siblings_settings_but_not_its_price() {
        let catalog = Catalog::builtin();
        let known =
            provider::resolve_model_spec(&profile(&catalog, "anthropic"), "claude-opus-5-5");
        assert!(known.pricing.is_some());
        catalog
            .set_found(&json!({"models": {"anthropic": [
                {"id": "claude-opus-6", "context_window": 2000000, "image_input": true},
                {"id": "claude-opus-5-5", "context_window": 1}
            ]}}))
            .unwrap();
        let anthropic = profile(&catalog, "anthropic");
        assert_eq!(
            anthropic
                .models
                .iter()
                .filter(|model| *model == "claude-opus-5-5")
                .count(),
            1
        );
        assert_eq!(anthropic.models[0], "claude-opus-6");
        let new = provider::resolve_model_spec(&anthropic, "claude-opus-6");
        assert_eq!(new.effort_levels, known.effort_levels);
        assert_eq!(new.max_output_tokens, known.max_output_tokens);
        assert_eq!(new.context_window, Some(2_000_000));
        assert!(new.image_input);
        assert_eq!(
            new.pricing,
            provider::resolve_model_spec(&anthropic, "no-such-model").pricing
        );
        // A curated model keeps its own settings whatever the list says.
        assert_eq!(
            provider::resolve_model_spec(&anthropic, "claude-opus-5-5"),
            known
        );
        // Its efforts are the sibling's, as the route sends them.
        let route = catalog.route("anthropic", Some("claude-opus-6")).unwrap();
        assert!(crate::shape::reasoning(&route, Effort::High).is_ok());
        // A sibling is one the catalog knows: what a list says of one new model is not
        // another's.
        catalog
            .set_found(&json!({"models": {"anthropic": [
                {"id": "claude-opus-7", "context_window": 3000000}, {"id": "claude-opus-6"}
            ]}}))
            .unwrap();
        assert_eq!(
            provider::resolve_model_spec(&profile(&catalog, "anthropic"), "claude-opus-6")
                .context_window,
            known.context_window
        );
    }

    #[test]
    fn a_new_model_is_asked_for_as_the_model_before_it_is_whichever_provider() {
        let catalog = Catalog::builtin();
        catalog
            .set_found(&json!({"models": {
                "openai": [{"id": "gpt-6.3-sol"}, {"id": "gpt-6.2-sol"}, {"id": "gpt-4.2"}],
                "kimi": [{"id": "k3.2-pro"}, {"id": "k3.1-pro"}],
                "anthropic": [{"id": "claude-haiku-5-6"}, {"id": "claude-haiku-5-5"}]
            }}))
            .unwrap();
        // OpenAI's own API takes its GPT-6 models over the Responses API, each by name:
        // a new one goes there too (by its own name it would go over Chat Completions,
        // which they refuse for tool calls), and the request names the new model.
        let openai = profile(&catalog, "openai");
        assert_eq!(openai.models[0], "gpt-6.3-sol");
        assert_eq!(
            openai.model_specs["gpt-6.3-sol"].follows.as_deref(),
            Some("gpt-6.2-sol")
        );
        let new = catalog.route("openai", Some("gpt-6.3-sol")).unwrap();
        let known = catalog.route("openai", Some("gpt-6.2-sol")).unwrap();
        assert_eq!(new.contract, RequestContract::OpenAiResponses);
        assert_eq!(new.endpoint, known.endpoint);
        assert_eq!(
            (new.model.as_str(), new.rules.as_str()),
            ("gpt-6.3-sol", "gpt-6.2-sol")
        );
        for effort in [Effort::Default, Effort::Off, Effort::Low, Effort::Max] {
            assert_eq!(
                crate::shape::reasoning(&new, effort)
                    .map(|r| r.fields)
                    .map_err(|_| ()),
                crate::shape::reasoning(&known, effort)
                    .map(|r| r.fields)
                    .map_err(|_| ()),
                "{effort:?}"
            );
        }
        // One that goes as the model before it does: GPT-4.1's way and settings, not
        // those of the family's newest.
        let older = catalog.route("openai", Some("gpt-4.2")).unwrap();
        assert_eq!(older.contract, RequestContract::OpenAiChatCompletions);
        assert_eq!(older.rules, "gpt-4.1");
        assert!(crate::shape::reasoning(&older, Effort::High).is_err());
        // Kimi asks its newer models to think in a way of their own, by their names; a
        // model that follows one of them is asked the same.
        let kimi = catalog.route("kimi", Some("k3.2-pro")).unwrap();
        let k31 = catalog.route("kimi", Some("k3.1-pro")).unwrap();
        assert_eq!(kimi.rules, "k3.1-pro");
        assert_eq!(
            crate::shape::reasoning(&kimi, Effort::High).unwrap().fields,
            crate::shape::reasoning(&k31, Effort::High).unwrap().fields
        );
        // Claude: thinking cannot be turned off for Haiku 5.5, a rule by its name.
        let haiku = catalog
            .route("anthropic", Some("claude-haiku-5-6"))
            .unwrap();
        let haiku55 = catalog
            .route("anthropic", Some("claude-haiku-5-5"))
            .unwrap();
        assert_eq!(haiku.rules, "claude-haiku-5-5");
        assert_eq!(
            crate::shape::reasoning(&haiku, Effort::Off)
                .map(|r| r.fields)
                .map_err(|_| ()),
            crate::shape::reasoning(&haiku55, Effort::Off)
                .map(|r| r.fields)
                .map_err(|_| ())
        );
    }

    #[test]
    fn a_name_typed_in_follows_the_model_before_it_and_a_listed_one_is_as_listed() {
        // No list named it: typed by hand, as the model picker lets one.
        let catalog = Catalog::builtin();
        let typed = catalog.route("openai", Some("gpt-6.4-astra")).unwrap();
        assert_eq!(typed.rules, "gpt-6.2-astra");
        assert_eq!(typed.contract, RequestContract::OpenAiResponses);
        assert_eq!(
            provider::resolve_model_spec(&typed.profile, "gpt-6.4-astra").effort_levels,
            provider::resolve_model_spec(&typed.profile, "gpt-6.2-astra").effort_levels
        );
        // Its answers are capped as the followed model's are: GPT-4o answers at most
        // 16,384 tokens, and a model that follows it is asked for no more.
        let capped = catalog.route("openai", Some("gpt-4o")).unwrap();
        let follower = catalog.route("openai", Some("gpt-5o")).unwrap();
        assert_eq!(follower.rules, "gpt-4o");
        let asked = crate::shape::output_tokens(&capped, Effort::Default);
        assert_eq!(asked.2, Some(16_384));
        assert_eq!(
            crate::shape::output_tokens(&follower, Effort::Default),
            asked
        );
        assert_eq!(
            crate::shape::output_tokens(&typed, Effort::High),
            crate::shape::output_tokens(
                &catalog.route("openai", Some("gpt-6.2-astra")).unwrap(),
                Effort::High
            )
        );
        // The catalog itself is as it was (the route's own copy says what it follows).
        assert!(
            !profile(&catalog, "openai")
                .model_specs
                .contains_key("gpt-6.4-astra")
        );
        // A name of no family the provider has follows nothing.
        let alone = catalog.route("openai", Some("something-else")).unwrap();
        assert_eq!(alone.rules, "something-else");
        // A model the catalog lists is as the catalog has it, whatever its family: a
        // catalog's author says what it follows.
        let own = Catalog::from_json(&json!({"version": 4, "providers": [{
            "id": "openai", "display_name": "OpenAI API", "api_provider": "openai",
            "request_contract": "openai-chat-completions", "base_url": "https://api.openai.com",
            "default_model": "gpt-6.2-sol", "models": ["gpt-6.2-sol", "gpt-6.5-sol", "gpt-6.6-sol"],
            "requires_api_key": true,
            "model_specs": {"gpt-6.6-sol": {"follows": "gpt-6.2-sol"}}
        }]}))
        .unwrap();
        assert_eq!(
            own.route("openai", Some("gpt-6.5-sol")).unwrap().rules,
            "gpt-6.5-sol"
        );
        let said = own.route("openai", Some("gpt-6.6-sol")).unwrap();
        assert_eq!(said.rules, "gpt-6.2-sol");
        assert_eq!(said.contract, RequestContract::OpenAiResponses);
    }

    #[test]
    fn a_new_model_goes_where_the_list_puts_it_among_the_known_ones() {
        let catalog = Catalog::builtin();
        let before = profile(&catalog, "glm").models;
        catalog
            .set_found(&json!({"models": {"glm": [
                {"id": "glm-5.5"}, {"id": "glm-5.4"}, {"id": "glm-5-turbo"}, {"id": "glm-5.3"},
                {"id": "glm-4.6"}, {"id": "glm-4.5"}
            ]}}))
            .unwrap();
        let models = profile(&catalog, "glm").models;
        let at = |id: &str| models.iter().position(|m| m == id).unwrap();
        assert_eq!(at("glm-5.5"), 0);
        assert_eq!(at("glm-5-turbo"), at("glm-5.4") + 1);
        assert_eq!(at("glm-4.5"), at("glm-4.6") + 1);
        assert_eq!(models.len(), before.len() + 3);
    }

    #[test]
    fn a_default_the_provider_does_not_list_gives_way_to_its_first() {
        let catalog = Catalog::builtin();
        let plan = profile(&catalog, "chatgpt-plan");
        assert_eq!(plan.default_model, "gpt-6.2-sol");
        // A plan whose list lacks it (a free one, say).
        catalog
            .set_found(&json!({"models": {"chatgpt-plan": [{"id": "gpt-6.1-terra"}, {"id": "gpt-6-luna"}]}}))
            .unwrap();
        assert_eq!(
            profile(&catalog, "chatgpt-plan").default_model,
            "gpt-6.1-terra"
        );
        // One that lists it keeps it.
        catalog
            .set_found(&json!({"models": {"chatgpt-plan": [{"id": "gpt-6.3-sol"}, {"id": "gpt-6.2-sol"}]}}))
            .unwrap();
        assert_eq!(
            profile(&catalog, "chatgpt-plan").default_model,
            "gpt-6.2-sol"
        );
    }

    #[test]
    fn what_a_later_call_does_not_name_goes_and_a_refusal_changes_nothing() {
        let catalog = Catalog::builtin();
        catalog
            .set_found(&json!({"models": {"glm": [{"id": "glm-5-turbo"}]}}))
            .unwrap();
        assert_eq!(profile(&catalog, "glm").models[0], "glm-5-turbo");
        for bad in [
            json!({"models": {"glm": [{"id": "has space"}]}}),
            json!({"models": {"glm": [{"id": "x", "price": 1}]}}),
            json!({"extra": {}}),
            json!({"local": [{"id": "openai", "models": [{"id": "x"}]}]}),
            json!({"local": [{"id": "Bad", "name": "x", "base_url": "http://127.0.0.1:1", "models": [{"id": "x"}]}]}),
            json!({"local": [{"id": "srv", "name": "x", "base_url": "ftp://127.0.0.1", "models": [{"id": "x"}]}]}),
        ] {
            assert!(catalog.set_found(&bad).is_err(), "{bad}");
        }
        assert_eq!(profile(&catalog, "glm").models[0], "glm-5-turbo");
        catalog.set_found(&json!({})).unwrap();
        assert!(
            !profile(&catalog, "glm")
                .models
                .iter()
                .any(|m| m == "glm-5-turbo")
        );
    }

    #[test]
    fn a_server_on_this_computer_becomes_a_free_provider_taking_no_key() {
        let catalog = Catalog::builtin();
        catalog
            .set_found(&json!({"local": [{
                "id": "ollama", "name": "Ollama", "base_url": "http://127.0.0.1:11434/v1/",
                "models": [
                    {"id": "qwen3:8b", "context_window": 32768, "tools": true, "reasoning": true},
                    {"id": "gemma3:4b", "context_window": 8192, "image_input": true, "reasoning": false}
                ]
            }]}))
            .unwrap();
        let ollama = profile(&catalog, "ollama");
        assert!(!ollama.requires_api_key);
        assert_eq!(ollama.base_url, "http://127.0.0.1:11434/v1");
        assert_eq!(ollama.default_model, "qwen3:8b");
        let spec = provider::resolve_model_spec(&ollama, "qwen3:8b");
        assert_eq!(spec.context_window, Some(32768));
        assert_eq!(spec.pricing.map(|p| p.input_usd_per_mtok), Some(0.0));
        let route = catalog.route("ollama", Some("qwen3:8b")).unwrap();
        assert_eq!(route.endpoint, "http://127.0.0.1:11434/v1/chat/completions");
        // Ollama turns thinking off with `none`, and takes an effort only for a model
        // that thinks.
        let off = crate::shape::reasoning(&route, Effort::Off).unwrap();
        assert_eq!(off.fields, vec![("reasoning_effort", json!("none"))]);
        let high = crate::shape::reasoning(&route, Effort::High).unwrap();
        assert!(
            !high
                .fields
                .iter()
                .any(|(name, _)| *name == "chat_template_kwargs")
        );
        let gemma = catalog.route("ollama", Some("gemma3:4b")).unwrap();
        assert!(crate::shape::reasoning(&gemma, Effort::High).is_err());
        assert!(crate::shape::reasoning(&gemma, Effort::Default).is_ok());
        // Found again without it, the server's provider goes.
        catalog.set_found(&json!({"local": []})).unwrap();
        assert!(provider::find_provider_profile(&catalog.provider_catalog(), "ollama").is_none());
    }

    /// What `model` of `provider` is sent for `effort`.
    fn effort_sent(catalog: &Catalog, provider: &str, model: &str, effort: Effort) -> Value {
        let route = catalog.route(provider, Some(model)).unwrap();
        crate::shape::reasoning(&route, effort)
            .unwrap()
            .fields
            .into_iter()
            .find(|(name, _)| *name == "reasoning_effort")
            .map_or(Value::Null, |(_, sent)| sent)
    }

    #[test]
    fn a_server_that_says_which_efforts_its_model_takes_is_asked_for_those() {
        // llama.cpp with a model whose template takes low, high and xhigh and refuses every
        // other (as Qwen4's does): found by itself, and as a provider of the user's own list
        // that takes a key and says nothing of its efforts.
        let efforts = json!(["low", "high", "xhigh"]);
        let catalog = Catalog::from_json(&json!({"version": 4, "providers": [{
            "id": "mine", "display_name": "Mine", "api_provider": "openai",
            "request_contract": "openai-chat-completions", "base_url": "http://127.0.0.1:8080",
            "default_model": "loaded", "models": ["loaded", "stated"], "requires_api_key": true,
            "model_specs": {
                "loaded": {"context_window": 131072, "effort_levels": []},
                "stated": {"effort_levels": ["low", "medium"]}
            }
        }]}))
        .unwrap();
        let sent = |provider: &str, model: &str| {
            [
                Effort::Default,
                Effort::Low,
                Effort::Medium,
                Effort::High,
                Effort::XHigh,
                Effort::Max,
            ]
            .map(|effort| effort_sent(&catalog, provider, model, effort))
        };
        // Nothing known of them: at most high.
        assert_eq!(
            json!(sent("mine", "loaded")),
            json!([null, "low", "medium", "high", "high", "high"])
        );
        catalog
            .set_found(&json!({
                "models": {"mine": [{"id": "loaded", "effort_levels": efforts},
                                    {"id": "stated", "effort_levels": efforts}]},
                "local": [{"id": "local", "models": [{"id": "loaded", "effort_levels": efforts}]}]
            }))
            .unwrap();
        for provider in ["mine", "local"] {
            assert_eq!(
                json!(sent(provider, "loaded")),
                json!([null, "low", "low", "high", "xhigh", "xhigh"]),
                "{provider}"
            );
        }
        // The rest of its entry stays, and efforts the user's list states are the user's.
        let mine = profile(&catalog, "mine");
        assert_eq!(mine.model_specs["loaded"].context_window, Some(131_072));
        assert_eq!(mine.model_specs["stated"].effort_levels, ["low", "medium"]);
        // Gone with the server's word; anything but a few short names is refused.
        catalog.set_found(&json!({})).unwrap();
        assert_eq!(
            effort_sent(&catalog, "mine", "loaded", Effort::XHigh),
            "high"
        );
        for bad in [
            json!("high"),
            json!([1]),
            json!([""]),
            json!(["X high"]),
            json!(vec!["low"; 9]),
        ] {
            let found = json!({"models": {"mine": [{"id": "loaded", "effort_levels": bad}]}});
            assert!(catalog.set_found(&found).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_model_on_this_computer_asks_for_at_most_half_its_window() {
        // Ollama ran the model with 32,768 tokens of context; max effort asks for
        // an answer and a reasoning allowance of 98,304. Asked for in full, the history
        // had no room and compaction never came (2026-12-02, an Ollama thread halted).
        let catalog = Catalog::builtin();
        catalog
            .set_found(&json!({"local": [{
                "id": "ollama", "name": "Ollama", "base_url": "http://127.0.0.1:11434/v1/",
                "models": [
                    {"id": "inkling-2-mini:latest", "context_window": 32768, "tools": true, "reasoning": true},
                    {"id": "big:latest", "context_window": 131072, "tools": true, "reasoning": true}
                ]
            }]}))
            .unwrap();
        for (model, cap) in [("inkling-2-mini:latest", 16_384), ("big:latest", 65_536)] {
            let route = catalog.route("ollama", Some(model)).unwrap();
            for effort in [Effort::Default, Effort::High, Effort::Max] {
                let reasoning = crate::shape::reasoning(&route, effort).unwrap();
                assert!(
                    reasoning.answer + reasoning.allowance <= cap,
                    "{model} {effort:?}"
                );
                assert!(
                    reasoning.answer >= cap.min(32_768) / 2,
                    "{model} {effort:?}"
                );
                let budget = crate::shape::history_budget(&route, effort).unwrap();
                assert!(
                    budget >= crate::driver::token_bytes(u64::from(cap)),
                    "{model} {effort:?}: history keeps the half the reply leaves: {budget}"
                );
            }
            let max = crate::shape::reasoning(&route, Effort::Max).unwrap();
            assert!(
                max.fields.contains(&("max_tokens", json!(cap))),
                "{model}: {:?}",
                max.fields
            );
        }
    }

    #[test]
    fn a_small_window_keeps_room_for_the_system_text_and_tools_beside_its_history() {
        // The route's budget leaves a fifth of the room beside the reply for the system
        // text and tools: a 32K model at max effort has 3,277 tokens of it, and Spindle's
        // every tool and its prompt take more (the browser's page tools and guide, more
        // again). Its history then keeps less, so the request fits the window; a large
        // window keeps what it kept.
        use crate::driver::{HISTORY_MIN, history_room};
        use crate::shape::Offer;
        let offered = Offer::BUILTIN.bytes(true, true, None);
        assert!(
            offered > 10 * 1024,
            "every built-in tool and the prompt: {offered} bytes"
        );
        let catalog = Catalog::builtin();
        catalog
            .set_found(&json!({"local": [{
                "id": "ollama", "name": "Ollama", "base_url": "http://127.0.0.1:11434/v1/",
                "models": [{"id": "small:latest", "context_window": 32768, "tools": true, "reasoning": true}]
            }]}))
            .unwrap();
        let route = catalog.route("ollama", Some("small:latest")).unwrap();
        let window = crate::shape::window(&route).unwrap();
        let reasoning = crate::shape::reasoning(&route, Effort::Max).unwrap();
        let reply = reasoning.answer + reasoning.allowance;
        let budget = crate::shape::history_budget(&route, Effort::Max).unwrap();
        let room = history_room(budget, Some(window), reply, offered);
        assert!(room < budget, "{room} of {budget}");
        // History, prompt and tools at three bytes a token, and the reply: within it.
        assert!(
            (room + offered) as u64 / 3 + u64::from(reply) <= window,
            "{room} + {offered} bytes and {reply} tokens in {window}"
        );
        // Nothing to spare: the floor holds.
        assert_eq!(history_room(budget, Some(8192), 4096, offered), HISTORY_MIN);
        // Unknown windows, and every catalog model at every effort: as before.
        assert_eq!(history_room(budget, None, reply, offered), budget);
        let models = provider::default_provider_catalog();
        let mut checked = 0;
        for profile in &models.providers {
            for model in provider::curated_provider_models(profile) {
                let Ok(route) = catalog.route(&profile.id, Some(&model)) else {
                    continue;
                };
                let Some(window) = crate::shape::window(&route) else {
                    continue;
                };
                for effort in Effort::ALL {
                    let (Ok(budget), Ok(reasoning)) = (
                        crate::shape::history_budget(&route, effort),
                        crate::shape::reasoning(&route, effort),
                    ) else {
                        continue;
                    };
                    let reply = reasoning.answer + reasoning.allowance;
                    assert_eq!(
                        history_room(budget, Some(window), reply, offered),
                        budget,
                        "{}/{model} {effort:?}",
                        profile.id
                    );
                    checked += 1;
                }
            }
        }
        assert!(checked > 400, "{checked}");
    }

    #[test]
    fn a_server_the_catalog_names_gets_the_servers_models() {
        let catalog = Catalog::builtin();
        catalog
            .set_found(&json!({"local": [{"id": "local", "models": [{"id": "my-model.gguf", "context_window": 65536}]}]}))
            .unwrap();
        let local = profile(&catalog, "local");
        assert_eq!(local.models, vec!["my-model.gguf"]);
        assert_eq!(local.default_model, "my-model.gguf");
        assert_eq!(local.base_url, "http://127.0.0.1:8080");
        assert_eq!(
            provider::resolve_model_spec(&local, "my-model.gguf").context_window,
            Some(65536)
        );
    }

    #[test]
    fn a_keyless_provider_on_this_computer_takes_its_servers_models_whatever_its_id() {
        let own = |id: &str, base_url: &str, key: bool| {
            json!({
                "id": id, "display_name": id, "api_provider": "anthropic",
                "request_contract": "anthropic-messages", "base_url": base_url,
                "default_model": "kept", "models": ["kept"], "requires_api_key": key
            })
        };
        let catalog = Catalog::from_json(&json!({"version": 4, "providers": [
            own("my_proxy.v2", "http://localhost:9000", false),
            own("elsewhere", "http://192.168.1.5:9000", false),
            own("keyed", "http://127.0.0.1:9001", true)
        ]}))
        .unwrap();
        // An id and a contract of its own: its models are the server's.
        catalog
            .set_found(&json!({"local": [{"id": "my_proxy.v2", "models": [{"id": "Served-Model", "context_window": 65536}]}]}))
            .unwrap();
        let proxy = profile(&catalog, "my_proxy.v2");
        assert_eq!(proxy.models, vec!["Served-Model"]);
        assert_eq!(proxy.default_model, "Served-Model");
        assert_eq!(proxy.base_url, "http://localhost:9000");
        assert_eq!(
            provider::resolve_model_spec(&proxy, "Served-Model").context_window,
            Some(65536)
        );
        // Not one on another machine, nor one that takes a key (its list is asked with it).
        for id in ["elsewhere", "keyed"] {
            let refused = catalog
                .set_found(&json!({"local": [{"id": id, "models": [{"id": "x"}]}]}))
                .unwrap_err();
            assert!(
                refused.contains("not a server on this computer"),
                "{refused}"
            );
        }
    }

    #[test]
    fn a_listed_name_counts_as_the_catalog_names_it() {
        let catalog = Catalog::builtin();
        let kimi = profile(&catalog, "kimi");
        assert_eq!(kimi.default_model, "k3.1-pro");
        // An alias of the default is the default, listed; a name GLM's own naming would
        // send as another (`glm-cogview-4`) could not be asked for, so it is left out.
        catalog
            .set_found(&json!({"models": {
                "kimi": [{"id": "kimi-k4-pro"}, {"id": "kimi-k3.1-pro"}],
                "glm": [{"id": "cogview-4"}, {"id": "glm-6"}, {"id": "glm-5.3"}]
            }}))
            .unwrap();
        let kimi = profile(&catalog, "kimi");
        assert_eq!(kimi.default_model, "k3.1-pro");
        assert_eq!(kimi.models[..2], ["kimi-k4-pro", "k3.1-pro"]);
        let glm = profile(&catalog, "glm");
        assert!(!glm.models.iter().any(|model| model.contains("cogview")));
        assert_eq!(glm.models[..2], ["glm-6", "glm-5.4"]);
        assert_eq!(glm.default_model, "glm-5.3");
        // Its default not listed: the first listed that can be asked for.
        catalog
            .set_found(&json!({"models": {"glm": [{"id": "cogview-4"}, {"id": "glm-6"}]}}))
            .unwrap();
        assert_eq!(profile(&catalog, "glm").default_model, "glm-6");
    }

    #[test]
    fn each_contract_lists_its_models_beside_its_requests() {
        let url = |base, contract| models_url(base, contract);
        assert_eq!(
            url(
                "https://api.openai.com",
                RequestContract::OpenAiChatCompletions
            ),
            "https://api.openai.com/v1/models"
        );
        assert_eq!(
            url("https://api.openai.com/v1/", RequestContract::ChatGptPlan),
            "https://api.openai.com/v1/models"
        );
        assert_eq!(
            url(
                "https://api.z.ai/api/anthropic",
                RequestContract::AnthropicMessages
            ),
            "https://api.z.ai/api/anthropic/v1/models?limit=1000"
        );
        assert_eq!(
            url(
                "https://chatgpt.com/backend-api/codex",
                RequestContract::ChatGptResponses
            ),
            format!(
                "https://chatgpt.com/backend-api/codex/models?client_version={CODEX_LIST_VERSION}"
            )
        );
        assert_eq!(
            url(
                "http://127.0.0.1:11434/v1",
                RequestContract::OpenAiChatCompletions
            ),
            "http://127.0.0.1:11434/v1/models"
        );
    }
}
