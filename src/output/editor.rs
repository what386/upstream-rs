use std::collections::HashMap;

use anyhow::Result;

use super::prompt::{prompt_menu_text, select_menu};

pub(crate) struct Editor {
    pub title: &'static str,
    pub review_title: &'static str,
    pub empty_review_title: &'static str,
    pub sections: &'static [Section],
}

pub(crate) struct Section {
    pub name: &'static str,
    pub fields: &'static [Field],
}

pub(crate) struct Field {
    pub key: &'static str,
    pub label: &'static str,
    pub description: &'static str,
    pub input: Input,
}

pub(crate) enum Input {
    Toggle,
    Integer,
    Choice(&'static [&'static str]),
}

pub(crate) trait Draft {
    /// Return the display values for every field in the editor.
    fn values(&self) -> HashMap<String, String>;

    /// Validate and apply a change to the draft. Leave it intact on failure.
    fn stage(&mut self, key: &str, value: &str) -> Result<()>;

    /// Replace all draft values with their defaults.
    fn stage_defaults(&mut self);
}

impl Editor {
    /// Edit the draft and return whether the user confirmed saving it.
    pub fn run(&self, draft: &mut impl Draft, defaults: &HashMap<String, String>) -> Result<bool> {
        let original = draft.values();
        let mut items: Vec<_> = self
            .sections
            .iter()
            .map(|section| section.name.to_owned())
            .collect();

        let review_index = items.len();
        items.push("Review and save".to_owned());
        let reset_index = items.len();
        items.push("Reset to defaults".to_owned());
        items.push("Cancel".to_owned());

        let mut selected = 0;
        while let Some(index) = select_menu(self.title, &items, None, selected)? {
            selected = index;
            if let Some(section) = self.sections.get(index) {
                edit_section(section, draft, defaults)?;
                continue;
            }

            if index == reset_index {
                draft.stage_defaults();
            } else if index != review_index {
                break;
            }

            if self.review_changes(draft, &original)? {
                return Ok(true);
            }
        }

        Ok(false)
    }

    fn review_changes(
        &self,
        draft: &mut impl Draft,
        original: &HashMap<String, String>,
    ) -> Result<bool> {
        let mut selected = 0;
        loop {
            let current = draft.values();
            let changes: Vec<_> = self
                .sections
                .iter()
                .flat_map(|section| section.fields)
                .filter(|field| original[field.key] != current[field.key])
                .collect();

            if changes.is_empty() {
                select_menu(self.empty_review_title, &["Back".to_owned()], None, 0)?;
                return Ok(false);
            }

            let mut items: Vec<_> = changes
                .iter()
                .map(|field| {
                    let key = field.key;
                    format!("{key}  {} → {}", original[key], current[key])
                })
                .collect();

            items.push("Save changes".to_owned());
            items.push("Back".to_owned());
            let Some(index) = select_menu(
                self.review_title,
                &items,
                None,
                selected.min(changes.len() - 1),
            )?
            else {
                return Ok(false);
            };

            let Some(field) = changes.get(index) else {
                return Ok(index == changes.len());
            };

            selected = index;
            field.edit(draft, &current[field.key])?;
        }
    }
}

fn edit_section(
    section: &Section,
    draft: &mut impl Draft,
    defaults: &HashMap<String, String>,
) -> Result<()> {
    let mut selected = 0;
    loop {
        let current = draft.values();
        let mut items = Vec::new();
        let mut previews = Vec::new();
        for field in section.fields {
            let value = &current[field.key];
            let default = &defaults[field.key];
            items.push(format!("{} = {value}  (default {default})", field.label));
            let action = match field.input {
                Input::Toggle => "Enter to toggle",
                _ => "Enter to edit",
            };

            previews.push(format!("{}\n{action}", field.description));
        }

        items.push("Back".to_owned());
        previews.push(String::new());

        let Some(index) = select_menu(section.name, &items, Some(&previews), selected)? else {
            return Ok(());
        };

        let Some(field) = section.fields.get(index) else {
            return Ok(());
        };

        selected = index;
        field.edit(draft, &current[field.key])?;
    }
}

impl Field {
    fn edit(&self, draft: &mut impl Draft, current: &str) -> Result<()> {
        match self.input {
            Input::Toggle => {
                let value = !current.parse::<bool>()?;
                draft.stage(self.key, if value { "true" } else { "false" })?;
            }
            Input::Integer => {
                while let Some(value) = prompt_menu_text(self.key, current)? {
                    let value = value.trim();
                    if value.is_empty() {
                        break;
                    }

                    if let Ok(number) = value.parse::<i64>()
                        && draft.stage(self.key, &number.to_string()).is_ok()
                    {
                        break;
                    }

                    eprintln!("Enter a whole number in range for {}.", self.key);
                }
            }
            Input::Choice(choices) => {
                let selected = choices
                    .iter()
                    .position(|&choice| choice == current)
                    .unwrap_or_default();

                let items: Vec<_> = choices.iter().map(|&choice| choice.to_owned()).collect();
                if let Some(index) = select_menu(self.key, &items, None, selected)? {
                    draft.stage(self.key, choices[index])?;
                }
            }
        }

        Ok(())
    }
}
