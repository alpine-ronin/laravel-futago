import { Head, Link, useForm } from '@inertiajs/react';
import type { FormEvent, ReactNode } from 'react';

type Organization = { id: number; name: string };

type Props = { organizations: Organization[] };

type ContactForm = {
    first_name: string;
    last_name: string;
    organization_id: number | null;
    email: string;
    phone: string;
    address: string;
    city: string;
    region: string;
    country: string;
    postal_code: string;
};

type TextField = Exclude<keyof ContactForm, 'organization_id' | 'country'>;

export default function Create({ organizations }: Props) {
    const form = useForm<ContactForm>('ContactsCreate', {
        first_name: '',
        last_name: '',
        organization_id: null,
        email: '',
        phone: '',
        address: '',
        city: '',
        region: '',
        country: '',
        postal_code: '',
    });

    function store(event: FormEvent) {
        event.preventDefault();
        form.post('/contacts');
    }

    function textInput(field: TextField, label: string) {
        return (
            <Field id={field} label={label} error={form.errors[field]}>
                <input
                    id={field}
                    type="text"
                    className="form-input"
                    value={form.data[field]}
                    onChange={(event) => form.setData(field, event.target.value)}
                />
            </Field>
        );
    }

    return (
        <main>
            <Head title="Create Contact" />
            <h1 className="mb-8 text-3xl font-bold">
                <Link className="text-indigo-400 hover:text-indigo-600" href="/contacts">
                    Contacts
                </Link>
                <span className="font-medium text-indigo-400">/</span> Create
            </h1>
            <div className="max-w-3xl overflow-hidden rounded-md bg-white shadow">
                <form onSubmit={store}>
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
                                value={form.data.country}
                                onChange={(event) => form.setData('country', event.target.value)}
                            >
                                <option value="" />
                                <option value="CA">Canada</option>
                                <option value="US">United States</option>
                            </select>
                        </Field>
                        {textInput('postal_code', 'Postal code')}
                    </div>
                    <div className="flex items-center justify-end border-t border-gray-100 bg-gray-50 px-8 py-4">
                        <button type="submit" className="btn-indigo" disabled={form.processing}>
                            Create Contact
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
