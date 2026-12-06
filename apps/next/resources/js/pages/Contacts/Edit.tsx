import { Head, Link, router, useForm } from '@inertiajs/react';
import type { FormEvent, ReactNode } from 'react';

type Organization = { id: number; name: string };

type Contact = {
    id: number;
    first_name: string;
    last_name: string;
    organization_id: number | null;
    email: string | null;
    phone: string | null;
    address: string | null;
    city: string | null;
    region: string | null;
    country: string | null;
    postal_code: string | null;
    deleted_at: string | null;
};

type Props = { contact: Contact; organizations: Organization[] };

type ContactForm = Omit<Contact, 'id' | 'deleted_at'>;

type TextField = Exclude<keyof ContactForm, 'organization_id' | 'country'>;

export default function Edit({ contact, organizations }: Props) {
    const form = useForm<ContactForm>(`ContactsEdit:${contact.id}`, {
        first_name: contact.first_name,
        last_name: contact.last_name,
        organization_id: contact.organization_id,
        email: contact.email,
        phone: contact.phone,
        address: contact.address,
        city: contact.city,
        region: contact.region,
        country: contact.country,
        postal_code: contact.postal_code,
    });

    function update(event: FormEvent) {
        event.preventDefault();
        form.put(`/contacts/${contact.id}`);
    }

    function destroy() {
        if (confirm('Are you sure you want to delete this contact?')) {
            router.delete(`/contacts/${contact.id}`);
        }
    }

    function restore() {
        if (confirm('Are you sure you want to restore this contact?')) {
            router.put(`/contacts/${contact.id}/restore`);
        }
    }

    function textInput(field: TextField, label: string) {
        return (
            <Field id={field} label={label} error={form.errors[field]}>
                <input
                    id={field}
                    type="text"
                    className="form-input"
                    value={form.data[field] ?? ''}
                    onChange={(event) => form.setData(field, event.target.value)}
                />
            </Field>
        );
    }

    const name = `${form.data.first_name} ${form.data.last_name}`;

    return (
        <main>
            <Head title={name} />
            <h1 className="mb-8 text-3xl font-bold">
                <Link className="text-indigo-400 hover:text-indigo-600" href="/contacts">
                    Contacts
                </Link>
                <span className="font-medium text-indigo-400">/</span> {name}
            </h1>
            {contact.deleted_at && (
                <div className="mb-6 flex max-w-3xl items-center justify-between rounded-sm bg-yellow-400 p-4">
                    <div className="text-sm text-yellow-800">This contact has been deleted.</div>
                    <button
                        className="text-sm text-yellow-800 hover:underline"
                        tabIndex={-1}
                        type="button"
                        onClick={restore}
                    >
                        Restore
                    </button>
                </div>
            )}
            <div className="max-w-3xl overflow-hidden rounded-md bg-white shadow">
                <form onSubmit={update}>
                    <div className="-mr-6 -mb-8 flex flex-wrap p-8">
                        {textInput('first_name', 'First name')}
                        {textInput('last_name', 'Last name')}
                        <Field id="organization_id" label="Organization" error={form.errors.organization_id}>
                            <select
                                id="organization_id"
                                className="form-select"
                                value={form.data.organization_id ?? ''}
                                onChange={(event) =>
                                    form.setData(
                                        'organization_id',
                                        event.target.value === '' ? null : Number(event.target.value),
                                    )
                                }
                            >
                                <option value="" />
                                {organizations.map((organization) => (
                                    <option key={organization.id} value={organization.id}>
                                        {organization.name}
                                    </option>
                                ))}
                            </select>
                        </Field>
                        {textInput('email', 'Email')}
                        {textInput('phone', 'Phone')}
                        {textInput('address', 'Address')}
                        {textInput('city', 'City')}
                        {textInput('region', 'Province/State')}
                        <Field id="country" label="Country" error={form.errors.country}>
                            <select
                                id="country"
                                className="form-select"
                                value={form.data.country ?? ''}
                                onChange={(event) =>
                                    form.setData('country', event.target.value === '' ? null : event.target.value)
                                }
                            >
                                <option value="" />
                                <option value="CA">Canada</option>
                                <option value="US">United States</option>
                            </select>
                        </Field>
                        {textInput('postal_code', 'Postal code')}
                    </div>
                    <div className="flex items-center border-t border-gray-100 bg-gray-50 px-8 py-4">
                        {!contact.deleted_at && (
                            <button
                                className="text-red-600 hover:underline"
                                tabIndex={-1}
                                type="button"
                                onClick={destroy}
                            >
                                Delete Contact
                            </button>
                        )}
                        <button type="submit" className="btn-indigo ml-auto" disabled={form.processing}>
                            Update Contact
                        </button>
                    </div>
                </form>
            </div>
        </main>
    );
}

function Field({ id, label, error, children }: { id: string; label: string; error?: string; children: ReactNode }) {
    return (
        <div className="w-full pr-6 pb-8 lg:w-1/2">
            <label className="form-label" htmlFor={id}>
                {label}:
            </label>
            {children}
            {error && <div className="form-error">{error}</div>}
        </div>
    );
}
